//! Pure-Rust 高速長距離スキップ共起 PPMI テーブル (`SZCL0001`) — 近距離/遠距離分離・ゼロアロケーション版。

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use crate::dict::{is_cjk_ideograph, is_katakana};
use crate::freq::{hash_bigram, hash_surface};

const COLLOC_MAGIC: &[u8; 8] = b"SZCL0001";

#[derive(Debug, Clone, Copy, Default)]
pub struct CollocScore {
    /// 直前 14 文字以内の近距離最強共起 PPMI（直接目的語・修飾語用）
    pub near_max_pmi: f32,
    /// 直前 48 文字＋文書文脈の最強共起 PPMI
    pub max_pmi: f32,
    /// 上位 3 共起の平均 PPMI
    pub top3_sum_pmi: f32,
}

/// ゼロアロケーションのスタック上キュー一覧（近距離フラグ付き）。
pub struct CueList {
    pub hashes: [u64; 32],
    pub is_near: [bool; 32],
    pub len: usize,
}

impl Default for CueList {
    fn default() -> Self {
        Self {
            hashes: [0; 32],
            is_near: [false; 32],
            len: 0,
        }
    }
}

impl CueList {
    #[inline]
    fn push(&mut self, h: u64, near: bool, max_len: usize) {
        let lim = max_len.min(32);
        for i in 0..self.len {
            if self.hashes[i] == h {
                if near {
                    self.is_near[i] = true;
                }
                return;
            }
        }
        if self.len < lim {
            self.hashes[self.len] = h;
            self.is_near[self.len] = near;
            self.len += 1;
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CollocTable {
    keys: Vec<u64>,
    vals: Vec<u8>,
    mask: usize,
    len: usize,
    max_pmi_scale: f32,
}

impl CollocTable {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn memory_bytes(&self) -> usize {
        self.keys.len() * 8 + self.vals.len()
    }

    /// 既存テーブルの全 `(pair_hash, quant_pmi)` エントリを走査する。
    pub fn iter_raw_entries(&self) -> impl Iterator<Item = (u64, u8)> + '_ {
        self.keys
            .iter()
            .copied()
            .zip(self.vals.iter().copied())
            .filter(|&(k, v)| k != 0 && v != 0)
    }

    pub fn max_pmi_scale(&self) -> f32 {
        self.max_pmi_scale
    }

    pub fn from_pairs(pairs: &[(u64, f32)], max_pmi_scale: f32) -> Self {
        if pairs.is_empty() {
            return Self::default();
        }
        let scale = max_pmi_scale.max(1.0);
        let cap = ((pairs.len() * 10 / 6).max(16)).next_power_of_two();
        let mask = cap - 1;
        let mut keys = vec![0u64; cap];
        let mut vals = vec![0u8; cap];
        let mut len = 0usize;
        for &(k, pmi) in pairs {
            if pmi <= 0.0 {
                continue;
            }
            let q = ((pmi / scale).clamp(0.0, 1.0) * 255.0).round() as u8;
            if q == 0 {
                continue;
            }
            let key = if k == 0 { 1 } else { k };
            let mut idx = (key as usize) & mask;
            loop {
                if keys[idx] == 0 {
                    keys[idx] = key;
                    vals[idx] = q;
                    len += 1;
                    break;
                }
                if keys[idx] == key {
                    if q > vals[idx] {
                        vals[idx] = q;
                    }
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
            max_pmi_scale: scale,
        }
    }

    #[inline]
    pub fn get_pair(&self, left_h: u64, right_h: u64) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        let key = hash_bigram(left_h, right_h);
        let k = if key == 0 { 1 } else { key };
        let mut idx = (k as usize) & self.mask;
        loop {
            let slot = self.keys[idx];
            if slot == k {
                return (self.vals[idx] as f32) * (1.0 / 255.0);
            }
            if slot == 0 {
                return 0.0;
            }
            idx = (idx + 1) & self.mask;
        }
    }

    pub fn save_to_file(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut w = BufWriter::new(File::create(path)?);
        w.write_all(COLLOC_MAGIC)?;
        w.write_all(&self.max_pmi_scale.to_le_bytes())?;
        w.write_all(&(self.len as u32).to_le_bytes())?;
        for (&k, &v) in self.keys.iter().zip(&self.vals) {
            if k != 0 && v != 0 {
                w.write_all(&k.to_le_bytes())?;
                w.write_all(&[v])?;
            }
        }
        w.flush()
    }

    pub fn load_from_file(path: &Path) -> io::Result<Self> {
        let mut r = BufReader::new(File::open(path)?);
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)?;
        if &magic != COLLOC_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid SZCL0001 magic",
            ));
        }
        let mut b4 = [0u8; 4];
        r.read_exact(&mut b4)?;
        let max_pmi_scale = f32::from_le_bytes(b4);
        r.read_exact(&mut b4)?;
        let n = u32::from_le_bytes(b4) as usize;

        let cap = ((n * 10 / 6).max(16)).next_power_of_two();
        let mask = cap - 1;
        let mut keys = vec![0u64; cap];
        let mut vals = vec![0u8; cap];
        let mut b9 = [0u8; 9];
        let mut len = 0usize;
        for _ in 0..n {
            r.read_exact(&mut b9)?;
            let k = u64::from_le_bytes([
                b9[0], b9[1], b9[2], b9[3], b9[4], b9[5], b9[6], b9[7],
            ]);
            let v = b9[8];
            let key = if k == 0 { 1 } else { k };
            let mut idx = (key as usize) & mask;
            loop {
                if keys[idx] == 0 {
                    keys[idx] = key;
                    vals[idx] = v;
                    len += 1;
                    break;
                }
                idx = (idx + 1) & mask;
            }
        }
        Ok(Self {
            keys,
            vals,
            mask,
            len,
            max_pmi_scale,
        })
    }

    /// 左文脈（直近 14 文字=近距離 / 直近 48 文字=遠距離）＋文書文脈からゼロアロケーションでキューを抽出する。
    pub fn extract_left_cues(left_context: &str, global_context: &[&str]) -> CueList {
        let mut cues = CueList::default();
        if !left_context.is_empty() {
            let mut total_chars = 0usize;
            let mut start_48 = 0usize;
            let mut start_14 = 0usize;
            for (bidx, _) in left_context.char_indices().rev() {
                total_chars += 1;
                if total_chars == 14 {
                    start_14 = bidx;
                }
                if total_chars == 48 {
                    start_48 = bidx;
                    break;
                }
            }
            if total_chars < 14 {
                start_14 = 0;
            }
            if total_chars < 48 {
                start_48 = 0;
            }
            // 近距離キューを先に抽出（is_near = true）
            push_content_cues(&left_context[start_14..], true, &mut cues, 14);
            // 遠距離キュー（48 文字全体）
            if start_48 < start_14 {
                push_content_cues(&left_context[start_48..start_14], false, &mut cues, 22);
            }
        }
        for &g in global_context.iter().rev() {
            if cues.len >= 32 {
                break;
            }
            push_content_cues(g, false, &mut cues, 32);
        }
        cues
    }

    #[inline]
    pub fn score_candidate(&self, left_cues: &CueList, surface: &str, stem: &str) -> CollocScore {
        if self.len == 0 || left_cues.len == 0 {
            return CollocScore::default();
        }
        let h_surf = hash_surface(surface);
        let h_stem = if stem != surface && stem.chars().any(is_cjk_ideograph) {
            Some(hash_surface(stem))
        } else {
            None
        };

        let mut near_max = 0.0f32;
        let mut top1 = 0.0f32;
        let mut top2 = 0.0f32;
        let mut top3 = 0.0f32;

        for i in 0..left_cues.len {
            let lh = left_cues.hashes[i];
            let mut s = self.get_pair(lh, h_surf);
            if let Some(hs) = h_stem {
                let ss = self.get_pair(lh, hs) * 0.85;
                if ss > s {
                    s = ss;
                }
            }
            if left_cues.is_near[i] && s > near_max {
                near_max = s;
            }
            if s > top1 {
                top3 = top2;
                top2 = top1;
                top1 = s;
            } else if s > top2 {
                top3 = top2;
                top2 = s;
            } else if s > top3 {
                top3 = s;
            }
        }
        CollocScore {
            near_max_pmi: near_max,
            max_pmi: top1,
            top3_sum_pmi: (top1 + top2 + top3) * (1.0 / 3.0),
        }
    }
}

/// ゼロアロケーションでテキストから漢字語・カタカナ語・漢字2文字部分語ハッシュを `CueList` へ追加。
fn push_content_cues(text: &str, is_near: bool, out: &mut CueList, max_total: usize) {
    let mut chars = ['\0'; 64];
    let mut n = 0usize;
    for ch in text.chars() {
        if n >= 64 {
            break;
        }
        chars[n] = ch;
        n += 1;
    }
    let mut i = 0usize;
    let mut utf8 = [0u8; 40];

    while i < n && out.len < max_total {
        if is_cjk_ideograph(chars[i]) {
            let start = i;
            while i < n && is_cjk_ideograph(chars[i]) {
                i += 1;
            }
            let run_len = i - start;
            if run_len <= 6 {
                let h = hash_chars(&chars[start..i], &mut utf8);
                out.push(h, is_near, max_total);
            }
            if run_len >= 3 {
                for k in start..=(i - 2) {
                    if out.len >= max_total {
                        break;
                    }
                    let h = hash_chars(&chars[k..k + 2], &mut utf8);
                    out.push(h, is_near, max_total);
                }
            }
        } else if is_katakana(chars[i]) {
            let start = i;
            while i < n && (is_katakana(chars[i]) || chars[i] == 'ー') {
                i += 1;
            }
            let run_len = i - start;
            if (2..=10).contains(&run_len) {
                let h = hash_chars(&chars[start..i], &mut utf8);
                out.push(h, is_near, max_total);
            }
        } else if chars[i].is_ascii_alphabetic() {
            let start = i;
            while i < n && (chars[i].is_ascii_alphanumeric() || chars[i] == '+' || chars[i] == '#') {
                i += 1;
            }
            let run_len = i - start;
            if (2..=12).contains(&run_len) {
                let h = hash_chars(&chars[start..i], &mut utf8);
                out.push(h, is_near, max_total);
            }
        } else {
            i += 1;
        }
    }
}

#[inline]
fn hash_chars(slice: &[char], tmp: &mut [u8; 40]) -> u64 {
    let mut len = 0usize;
    for &c in slice {
        let mut b = [0u8; 4];
        let s = c.encode_utf8(&mut b).as_bytes();
        if len + s.len() <= tmp.len() {
            tmp[len..len + s.len()].copy_from_slice(s);
            len += s.len();
        }
    }
    // SAFETY: valid UTF-8 encoded by `char::encode_utf8`
    let st = unsafe { std::str::from_utf8_unchecked(&tmp[..len]) };
    hash_surface(st)
}

/// `build_colloc` ビルダー用の高速 Vec 版ヘルパ。
pub fn push_content_hashes(text: &str, out: &mut Vec<u64>, max_total: usize) {
    let mut cues = CueList::default();
    let lim = max_total.min(32);
    push_content_cues(text, true, &mut cues, lim);
    for i in 0..cues.len {
        let h = cues.hashes[i];
        if !out.contains(&h) && out.len() < max_total {
            out.push(h);
        }
    }
}
