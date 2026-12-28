//! ゼロアロケーション FNV-1a 64-bit ハッシュ特徴抽出器 (`SZSK0006`)。
//!
//! ヒープ確保ゼロのスタック配列ベースで 8 距離スロット左文脈・読み/送り・候補特徴を抽出する。

use crate::dict::{Candidate, CandidateKind, is_cjk_ideograph, is_hiragana, is_katakana};

const FNV_OFFSET: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x100000001b3;

pub const NUM_CTX_SLOTS: usize = 8;
pub const LEFT_MORPH_DIM: usize = 12;

#[inline]
fn is_phrase_particle(ch: char) -> bool {
    matches!(ch, 'の' | 'が' | 'を' | 'に' | 'へ' | 'と' | 'で' | 'は' | 'も')
}

#[inline]
fn is_left_particle(ch: char) -> bool {
    is_phrase_particle(ch) || matches!(ch, 'や' | 'か')
}

#[inline]
fn is_sentence_boundary(ch: char) -> bool {
    matches!(ch, '。' | '！' | '？' | '!' | '?' | '\n')
}

#[inline]
fn is_left_number(ch: char) -> bool {
    ch.is_ascii_digit()
        || matches!(ch, '０'..='９')
        || "一二三四五六七八九十百千万億兆数何毎各第".contains(ch)
}

#[inline]
fn is_left_punct_or_quote(ch: char) -> bool {
    matches!(ch, '、' | '，' | ',' | '「' | '『' | '（' | '(')
}

#[inline]
fn is_adverb_or_te(ch: char) -> bool {
    matches!(ch, 'て' | 'で' | 'く' | 'に' | 'と')
}

pub struct LeftMorphFeatures {
    query: [f32; 8],
    ends_hiragana: bool,
}

impl LeftMorphFeatures {
    pub fn new(left_context: &str) -> Self {
        let mut chars = left_context.chars().rev();
        let last = chars.next();
        let char_len = last.map_or(0, |_| 1 + chars.take(39).count());
        Self {
            query: [
                f32::from(last.is_none_or(is_sentence_boundary)),
                f32::from(last.is_some_and(is_left_particle)),
                f32::from(last == Some('の')),
                f32::from(last.is_some_and(is_left_number)),
                f32::from(last.is_some_and(is_cjk_ideograph)),
                f32::from(last.is_some_and(is_left_punct_or_quote)),
                f32::from(last.is_some_and(is_adverb_or_te)),
                char_len as f32 / 40.0,
            ],
            ends_hiragana: last.is_some_and(is_hiragana),
        }
    }

    pub fn candidate_features(&self, cand: &Candidate) -> [f32; LEFT_MORPH_DIM] {
        let [_, _, ends_no, ends_num, ends_kanji, ..] = self.query;
        let single_kanji = cand.kind == CandidateKind::SingleKanji;
        let all_kanji = (ends_num != 0.0 || ends_kanji != 0.0)
            && !single_kanji
            && is_kanji_only(&cand.surface);
        let okuri = cand.kind == CandidateKind::OkuriAri;
        let mut out = [0.0; LEFT_MORPH_DIM];
        out[..8].copy_from_slice(&self.query);
        out[8] =
            ends_num * f32::from(single_kanji || (all_kanji && cand.surface.chars().count() <= 2));
        out[9] = ends_kanji * f32::from(single_kanji || all_kanji);
        out[10] = ends_no * f32::from(!okuri);
        out[11] = f32::from(self.ends_hiragana && ends_no == 0.0 && okuri);
        out
    }
}

fn left_class(last: Option<char>) -> &'static [u8] {
    match last {
        None => b"lcls:empty",
        Some(ch) if is_sentence_boundary(ch) => b"lcls:empty",
        Some(ch) if is_left_number(ch) => b"lcls:num",
        Some('の') => b"lcls:no",
        Some(ch) if is_left_particle(ch) => b"lcls:part",
        Some(ch) if is_cjk_ideograph(ch) => b"lcls:kanji",
        Some(ch) if is_adverb_or_te(ch) => b"lcls:te",
        Some(ch) if is_left_punct_or_quote(ch) => b"lcls:punct",
        _ => b"lcls:other",
    }
}

fn content_span_start(chars: &[char], end: usize, max_len: usize) -> usize {
    let len = chars[..end]
        .iter()
        .rev()
        .take(max_len)
        .take_while(|&&ch| is_cjk_ideograph(ch) || is_katakana(ch) || ch == 'ー')
        .count();
    end - len
}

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
    extract_query_features_stack_with_mode(
        left_context,
        global_context,
        reading,
        okuri,
        buckets,
        false,
    )
}

pub fn extract_query_features_stack_with_mode(
    left_context: &str,
    global_context: &[&str],
    reading: &str,
    okuri: Option<&str>,
    buckets: usize,
    rich_left_context: bool,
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

    if rich_left_context {
        for len in 5..=6usize.min(m) {
            out.push_slot(0, hash_tag_chars(b"end:", &l_chars[m - len..m], buckets));
        }

        let mut trailing_phrase = None;
        if m >= 2 && is_phrase_particle(l_chars[m - 1]) {
            let p = m - 1;
            let start = content_span_start(&l_chars, p, 8);
            if start < p {
                out.push_slot(0, hash_tag_chars(b"np:", &l_chars[start..p], buckets));
                out.push_slot(0, hash_tag_chars(b"np_p:", &l_chars[start..m], buckets));
                trailing_phrase = Some(p);
            }
        }

        for p in (m.saturating_sub(24)..m).rev() {
            if Some(p) == trailing_phrase || !is_phrase_particle(l_chars[p]) {
                continue;
            }
            let start = content_span_start(&l_chars, p, 6);
            if start < p {
                out.push_slot(1, hash_tag_chars(b"kp:", &l_chars[start..=p], buckets));
                break;
            }
        }
        out.push_slot(
            0,
            hash_tag_bytes(left_class(l_chars[..m].last().copied()), b"", buckets),
        );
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dict::CandidateSource;

    fn candidate(surface: &str, kind: CandidateKind) -> Candidate {
        Candidate {
            surface: surface.into(),
            stem: surface.into(),
            okuri: None,
            reading: String::new(),
            annotation: None,
            dict_prior: 0.0,
            freq_prior: 0.0,
            is_explicit_okuri: false,
            source: CandidateSource::SystemDict,
            kind,
        }
    }

    #[test]
    fn left_morph_query_and_candidate_interactions() {
        let noun = candidate("箇所", CandidateKind::Word);
        let verb = candidate("鳴い", CandidateKind::OkuriAri);
        let long = candidate("箇所数", CandidateKind::Word);
        let single = candidate("人々々", CandidateKind::SingleKanji);
        assert_eq!(
            LeftMorphFeatures::new("契約書の").candidate_features(&noun),
            [0., 1., 1., 0., 0., 0., 0., 0.1, 0., 0., 1., 0.]
        );
        assert_eq!(LeftMorphFeatures::new("猫の").candidate_features(&verb)[10..], [0., 0.]);
        assert_eq!(
            LeftMorphFeatures::new("書いて").candidate_features(&verb),
            [0., 0., 0., 0., 0., 0., 1., 0.075, 0., 0., 0., 1.]
        );
        assert_eq!(
            LeftMorphFeatures::new("第").candidate_features(&noun),
            [0., 0., 0., 1., 1., 0., 0., 0.025, 1., 1., 0., 0.]
        );
        assert_eq!(LeftMorphFeatures::new("第").candidate_features(&long)[8..10], [0., 1.]);
        assert_eq!(LeftMorphFeatures::new("第").candidate_features(&single)[8..10], [1., 1.]);
        for left in ["1", "１", "何", "数", "各"] {
            assert_eq!(LeftMorphFeatures::new(left).candidate_features(&noun)[8], 1.);
        }
        assert_eq!(LeftMorphFeatures::new("か").candidate_features(&noun)[1], 1.);
        assert_eq!(LeftMorphFeatures::new("は、").candidate_features(&noun)[5], 1.);
    }

    #[test]
    fn left_morph_empty_boundaries_and_length_cap() {
        let noun = candidate("人", CandidateKind::SingleKanji);
        assert_eq!(
            LeftMorphFeatures::new("").candidate_features(&noun),
            [1., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0.]
        );
        for boundary in ['。', '！', '？', '!', '?', '\n'] {
            let left = format!("文章{boundary}");
            let features = LeftMorphFeatures::new(&left).candidate_features(&noun);
            assert_eq!(features[0], 1.);
            assert_eq!(features[7], 3. / 40.);
        }
        assert_eq!(LeftMorphFeatures::new(&"あ".repeat(41)).candidate_features(&noun)[7], 1.);
    }

    #[test]
    fn rich_query_keeps_legacy_features_and_adds_phrase_hashes() {
        let buckets = 131_072;
        let left = "会社が見直したサーバーの";
        let legacy = extract_query_features_stack(left, &["文書"], "こうせい", None, buckets);
        let disabled = extract_query_features_stack_with_mode(left, &["文書"], "こうせい", None, buckets, false);
        let rich = extract_query_features_stack_with_mode(left, &["文書"], "こうせい", None, buckets, true);
        assert_eq!(legacy.slot_ids, disabled.slot_ids);
        assert_eq!(legacy.slot_lens, disabled.slot_lens);
        assert_eq!(legacy.rd_ids, rich.rd_ids);
        assert_eq!(legacy.rd_len, rich.rd_len);
        for slot in 0..NUM_CTX_SLOTS {
            let len = legacy.slot_lens[slot];
            assert_eq!(legacy.slot_ids[slot][..len], rich.slot_ids[slot][..len]);
            let added = &rich.slot_ids[slot][len..rich.slot_lens[slot]];
            match slot {
                0 => assert_eq!(
                    added,
                    [
                        hash_tag_str(b"end:", "サーバーの", buckets),
                        hash_tag_str(b"end:", "たサーバーの", buckets),
                        hash_tag_str(b"np:", "サーバー", buckets),
                        hash_tag_str(b"np_p:", "サーバーの", buckets),
                        hash_tag_str(b"lcls:no", "", buckets),
                    ]
                ),
                1 => assert_eq!(added, [hash_tag_str(b"kp:", "会社が", buckets)]),
                _ => assert!(added.is_empty()),
            }
        }
    }

    #[test]
    fn rich_query_handles_empty_and_limits_phrase_search() {
        let buckets = 131_072;
        let empty = extract_query_features_stack_with_mode("", &[], "", None, buckets, true);
        assert_eq!(empty.slot_lens, [1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(empty.slot_ids[0][0], hash_tag_str(b"lcls:empty", "", buckets));

        let old_pair = format!("会社が{}ひらがなの", "あ".repeat(24));
        let old_legacy = extract_query_features_stack(&old_pair, &[], "", None, buckets);
        let old_rich = extract_query_features_stack_with_mode(&old_pair, &[], "", None, buckets, true);
        assert_eq!(old_legacy.slot_lens[1], old_rich.slot_lens[1]);
        assert_eq!(old_legacy.slot_lens[0] + 3, old_rich.slot_lens[0]);

        let left = "漢一二三四五六七八がまた漢一二三四五六七八の";
        let legacy = extract_query_features_stack(left, &[], "", None, buckets);
        let rich = extract_query_features_stack_with_mode(left, &[], "", None, buckets, true);
        assert_eq!(rich.slot_ids[0][legacy.slot_lens[0] + 2], hash_tag_str(b"np:", "一二三四五六七八", buckets));
        assert_eq!(rich.slot_ids[1][legacy.slot_lens[1]], hash_tag_str(b"kp:", "三四五六七八が", buckets));
    }
}
