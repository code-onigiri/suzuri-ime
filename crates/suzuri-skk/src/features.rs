//! ゼロアロケーション FNV-1a 64-bit ハッシュ特徴抽出器 (`SZSK0006`)。
//!
//! ヒープ確保ゼロのスタック配列ベースで 8 距離スロット左文脈・読み/送り・候補特徴を抽出する。

use crate::dict::{Candidate, CandidateKind, is_cjk_ideograph, is_hiragana, is_katakana};

const FNV_OFFSET: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x100000001b3;

pub const NUM_CTX_SLOTS: usize = 8;

#[inline]
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = FNV_OFFSET;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

#[inline]
fn hash_tag_bytes(tag: &[u8], data: &[u8], buckets: usize) -> u32 {
    let mut h = FNV_OFFSET;
    for &b in tag {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    ((h as usize) % buckets) as u32
}

#[inline]
fn hash_tag_str(tag: &[u8], s: &str, buckets: usize) -> u32 {
    hash_tag_bytes(tag, s.as_bytes(), buckets)
}

#[inline]
fn hash_tag_pair(tag: &[u8], a: &str, b: &str, buckets: usize) -> u32 {
    let mut h = FNV_OFFSET;
    for &x in tag {
        h ^= x as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    for &x in a.as_bytes() {
        h ^= x as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h ^= b'\t' as u64;
    h = h.wrapping_mul(FNV_PRIME);
    for &x in b.as_bytes() {
        h ^= x as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    ((h as usize) % buckets) as u32
}

#[inline]
fn hash_tag_chars(tag: &[u8], chars: &[char], buckets: usize) -> u32 {
    let mut h = FNV_OFFSET;
    for &b in tag {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    let mut buf = [0u8; 4];
    for &c in chars {
        for &b in c.encode_utf8(&mut buf).as_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(FNV_PRIME);
        }
    }
    ((h as usize) % buckets) as u32
}

#[inline]
fn dist_to_slot8(dist_end: usize) -> usize {
    if dist_end <= 2 {
        0
    } else if dist_end <= 5 {
        1
    } else if dist_end <= 9 {
        2
    } else if dist_end <= 15 {
        3
    } else if dist_end <= 24 {
        4
    } else if dist_end <= 40 {
        5
    } else if dist_end <= 80 {
        6
    } else {
        7
    }
}

/// ゼロアロケーション 8-slot + reading/okuri 特徴バッファ（スタック格納）。
pub struct QueryFeatureBuf {
    pub slot_ids: [[u32; 128]; NUM_CTX_SLOTS],
    pub slot_lens: [usize; NUM_CTX_SLOTS],
    pub rd_ids: [u32; 32],
    pub rd_len: usize,
}

impl Default for QueryFeatureBuf {
    fn default() -> Self {
        Self {
            slot_ids: [[0; 128]; NUM_CTX_SLOTS],
            slot_lens: [0; NUM_CTX_SLOTS],
            rd_ids: [0; 32],
            rd_len: 0,
        }
    }
}

impl QueryFeatureBuf {
    #[inline]
    fn push_slot(&mut self, slot: usize, id: u32) {
        let len = self.slot_lens[slot];
        if len < 128 {
            self.slot_ids[slot][len] = id;
            self.slot_lens[slot] = len + 1;
        }
    }

    #[inline]
    fn push_rd(&mut self, id: u32) {
        if self.rd_len < 32 {
            self.rd_ids[self.rd_len] = id;
            self.rd_len += 1;
        }
    }
}

/// 左文脈（末尾最大 120 文字）＋文書文脈＋読み/送りの全特徴をヒープ確保ゼロで抽出する。
pub fn extract_query_features_stack(
    left_context: &str,
    global_context: &[&str],
    reading: &str,
    okuri: Option<&str>,
    buckets: usize,
) -> QueryFeatureBuf {
    let mut out = QueryFeatureBuf::default();

    // 左文脈末尾最大 120 文字をスタック配列へ取得
    let mut l_chars = ['\0'; 120];
    let mut m = 0usize;
    let l_start = left_context
        .char_indices()
        .rev()
        .nth(119)
        .map(|(i, _)| i)
        .unwrap_or(0);
    for ch in left_context[l_start..].chars() {
        if m >= 120 {
            break;
        }
        l_chars[m] = ch;
        m += 1;
    }

    for i in 0..m {
        let z1 = dist_to_slot8(m - i);
        out.push_slot(z1, hash_tag_chars(b"c1:", &l_chars[i..i + 1], buckets));
        if i + 1 < m {
            let z2 = dist_to_slot8(m - (i + 1));
            out.push_slot(z2, hash_tag_chars(b"c2:", &l_chars[i..i + 2], buckets));
        }
        if i + 2 < m {
            let z3 = dist_to_slot8(m - (i + 2));
            out.push_slot(z3, hash_tag_chars(b"c3:", &l_chars[i..i + 3], buckets));
        }
    }

    // 末尾直前の完全サフィックス（1〜4文字）を Slot 0 に明示タグで追加
    for len in 1..=4usize.min(m) {
        out.push_slot(0, hash_tag_chars(b"end:", &l_chars[m - len..m], buckets));
    }

    // global_context は Slot 7 へ投入（最大 60 文字相当）
    let mut g_rem = 60usize;
    let mut g_chars = ['\0'; 60];
    for &sent in global_context.iter().rev() {
        if g_rem == 0 {
            break;
        }
        let g_start = sent
            .char_indices()
            .rev()
            .nth(g_rem - 1)
            .map(|(i, _)| i)
            .unwrap_or(0);
        let mut gn = 0usize;
        for ch in sent[g_start..].chars() {
            if gn >= g_rem {
                break;
            }
            g_chars[gn] = ch;
            gn += 1;
        }
        g_rem -= gn;
        for i in 0..gn {
            if i + 1 < gn {
                out.push_slot(7, hash_tag_chars(b"c2:", &g_chars[i..i + 2], buckets));
            }
            if i + 2 < gn {
                out.push_slot(7, hash_tag_chars(b"c3:", &g_chars[i..i + 3], buckets));
            }
        }
    }

    // 読み・送り特徴
    out.push_rd(hash_tag_str(b"rd:", reading, buckets));
    let mut r_chars = ['\0'; 24];
    let mut rn = 0usize;
    for ch in reading.chars() {
        if rn >= 24 {
            break;
        }
        r_chars[rn] = ch;
        rn += 1;
    }
    for i in 0..rn.saturating_sub(1) {
        out.push_rd(hash_tag_chars(b"r2:", &r_chars[i..i + 2], buckets));
    }
    match okuri {
        Some(ok) if !ok.is_empty() => {
            out.push_rd(hash_tag_str(b"ok:", ok, buckets));
            if let Some(first) = ok.chars().next() {
                out.push_rd(hash_tag_chars(b"ok1:", &[first], buckets));
            }
        }
        _ => {
            out.push_rd(hash_tag_str(b"ok:", "<NONE>", buckets));
        }
    }

    out
}

/// 候補のハッシュ特徴 ID をスタック配列へゼロアロケーション抽出する（戻り値は書き込んだ個数）。
#[inline]
pub fn extract_candidate_features_stack(
    cand: &Candidate,
    buckets: usize,
    out: &mut [u32; 40],
) -> usize {
    let mut n = 0usize;
    let mut push = |id: u32| {
        if n < 40 {
            out[n] = id;
            n += 1;
        }
    };

    push(hash_tag_str(b"sf:", &cand.surface, buckets));
    push(hash_tag_pair(b"rp:", &cand.reading, &cand.surface, buckets));
    push(hash_tag_str(b"st:", &cand.stem, buckets));

    if let Some(ref ok) = cand.okuri {
        push(hash_tag_str(b"co:", ok, buckets));
        push(hash_tag_pair(b"so:", &cand.stem, ok, buckets));
    } else {
        push(hash_tag_str(b"co:", "<NONE>", buckets));
    }

    let is_fb = cand.kind == CandidateKind::KanaFallback;
    let t1: &[u8] = if is_fb { b"f1:" } else { b"s1:" };
    let t2: &[u8] = if is_fb { b"f2:" } else { b"s2:" };
    let t3: &[u8] = if is_fb { b"f3:" } else { b"s3:" };

    let mut chars = ['\0'; 16];
    let mut cn = 0usize;
    for ch in cand.surface.chars() {
        if cn >= 16 {
            break;
        }
        chars[cn] = ch;
        cn += 1;
    }
    for i in 0..cn {
        push(hash_tag_chars(t1, &chars[i..i + 1], buckets));
        if i + 1 < cn {
            push(hash_tag_chars(t2, &chars[i..i + 2], buckets));
        }
        if i + 2 < cn {
            push(hash_tag_chars(t3, &chars[i..i + 3], buckets));
        }
    }
    n
}

/// 文脈中の既出漢字（近距離左文脈 / 文書全体）をスタック配列で保持し、
/// 候補表記の漢字再出率（例: 「寮」→「退寮」、「市」→「市制」）を <0.3μs で算出する。
#[derive(Debug, Clone)]
pub struct KanjiReuseCache {
    near: [u32; 32],
    near_len: usize,
    doc: [u32; 96],
    doc_len: usize,
}

impl KanjiReuseCache {
    #[inline]
    pub fn new(left_context: &str, global_context: &[&str]) -> Self {
        let mut near = [0u32; 32];
        let mut near_len = 0usize;
        let mut doc = [0u32; 96];
        let mut doc_len = 0usize;

        let push_uniq = |arr: &mut [u32], len: &mut usize, code: u32| {
            if *len >= arr.len() {
                return;
            }
            for &x in &arr[..*len] {
                if x == code {
                    return;
                }
            }
            arr[*len] = code;
            *len += 1;
        };

        for (i, ch) in left_context.chars().rev().take(64).enumerate() {
            if is_cjk_ideograph(ch) {
                let code = ch as u32;
                if i < 36 {
                    push_uniq(&mut near, &mut near_len, code);
                }
                push_uniq(&mut doc, &mut doc_len, code);
            }
        }
        for seg in global_context.iter().rev().take(3) {
            for ch in seg.chars().rev().take(48) {
                if is_cjk_ideograph(ch) {
                    push_uniq(&mut doc, &mut doc_len, ch as u32);
                }
            }
        }
        Self {
            near,
            near_len,
            doc,
            doc_len,
        }
    }

    /// `(near_kanji_reuse_ratio, doc_kanji_reuse_ratio)` を `[0.0, 1.0]` で返す。
    /// 単漢字（例: `第二次世界` の直後の `第`）での誤発火を防ぐため、2文字以上の語のみ対象とする。
    #[inline]
    pub fn score(&self, surface: &str) -> (f32, f32) {
        if self.doc_len == 0 || surface.chars().count() < 2 {
            return (0.0, 0.0);
        }
        let mut total_k = 0u32;
        let mut hit_near = 0u32;
        let mut hit_doc = 0u32;
        for ch in surface.chars() {
            if is_cjk_ideograph(ch) {
                total_k += 1;
                let code = ch as u32;
                if self.near[..self.near_len].contains(&code) {
                    hit_near += 1;
                    hit_doc += 1;
                } else if self.doc[..self.doc_len].contains(&code) {
                    hit_doc += 1;
                }
            }
        }
        if total_k == 0 {
            return (0.0, 0.0);
        }
        let inv = 1.0 / (total_k as f32);
        (hit_near as f32 * inv, hit_doc as f32 * inv)
    }
}

/// 訂正記憶用の軽量な左文脈 4-slot シグネチャ（ゼロアロケーション）。
pub fn context_signature(left_context: &str) -> [u64; 4] {
    let mut starts = [usize::MAX; 8];
    let mut count = 0usize;
    for (bidx, _) in left_context.char_indices().rev().take(8) {
        starts[count] = bidx;
        count += 1;
    }
    let lens = [1usize, 2, 4, 8];
    let mut sig = [0u64; 4];
    for (idx, &len) in lens.iter().enumerate() {
        if count >= len {
            let s = &left_context[starts[len - 1]..];
            sig[idx] = fnv1a_64(s.as_bytes());
        }
    }
    sig
}

#[inline]
pub fn is_symbol_only(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| {
            matches!(
                c,
                '、' | '。' | '・' | '，' | '．' | '！' | '？' | '「' | '」' | '（' | '）' | 'ー'
                    | ',' | '.' | '!' | '?' | '-' | '_' | '/' | ':' | ';' | '〜' | '…'
            )
        })
}

#[inline]
pub fn is_katakana_only(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| is_katakana(c) || c == 'ー')
}

#[inline]
pub fn is_hiragana_only(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_hiragana)
}

#[inline]
pub fn is_kanji_only(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_cjk_ideograph)
}
