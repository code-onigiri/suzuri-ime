//! `<= 0.2 ms` Pure-Rust AVX2+FMA ゼロアロケーション FiLM-Gated 8-Slot 残差リランカー (`SZSK0006`)。
//!
//! 構造:
//! 1. 8距離スロット左文脈を Saliency-Weighted INT8 SIMD プーリング (`d_ctx = 64`)
//! 2. 読み/送り条件付き FiLM ゲート (`film = 1 + tanh(film_w @ rd_ok + film_b)`) を各スロットキーへ適用
//! 3. Factored Global Query (`[near_mix(64), far_mix(64), rd_ok(64)]`: `192 -> 128 -> 96`, v5比 7x 省演算)
//! 4. 8-Slot Direct Cross-Match (`max_slot`, `lse_slot`, `near_slot`) + Bi-Encoder (`s_sem`, `s_syn`)
//! 5. 38次元 Residual Fusion (`skip + MLP(38 -> 48 -> 1)`), すべてスタック配列＆AVX2 FMA 実行。

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use crate::colloc::CollocScore;
use crate::dict::{Candidate, CandidateKind, CandidateSource};
use crate::features::{
    KanjiReuseCache, LeftMorphFeatures, NUM_CTX_SLOTS, extract_candidate_features_stack,
    extract_query_features_stack, is_hiragana_only, is_kanji_only, is_katakana_only,
    is_symbol_only,
};
use crate::freq::CandidateStats;
use crate::history::HistorySignals;
use crate::sem::SemScore;
use crate::simd::{add_i8_scaled, dot_f32, linear_plain, linear_relu};

const MAGIC_V6: &[u8; 8] = b"SZSK0006";
const MAGIC_V7: &[u8; 8] = b"SZSK0007";
const MAGIC_V8: &[u8; 8] = b"SZSK0008";
const MAGIC_V9: &[u8; 8] = b"SZSK0009";
const MAGIC_V10: &[u8; 8] = b"SZSK0010";
const LEGACY_FUSION_IN_DIM: usize = 52;
pub const FUSION_IN_DIM: usize = 64;
const MAX_STACK_D: usize = 128;
pub(crate) const MAX_STACK_K: usize = 64;

#[derive(Debug, Clone)]
pub struct NeuralReranker {
    pub ctx_buckets: usize,
    pub cand_buckets: usize,
    pub d_ctx: usize,
    pub d_q_hidden: usize,
    pub d_sem: usize,
    pub d_syn: usize,
    pub d_fuse_hidden: usize,
    pub bilingual_aware: bool,
    rich_left_context: bool,

    ctx_emb_q: Vec<i8>,
    ctx_emb_scale: Vec<f32>,
    ctx_sal: Vec<f32>,

    cand_emb_q: Vec<i8>,
    cand_emb_scale: Vec<f32>,

    /// 4近距離スロット / 4遠距離スロットの学習済み混合重み
    near_slot_w: [f32; 4],
    far_slot_w: [f32; 4],

    /// Factored Query MLP: `(3 * d_ctx) -> d_q_hidden -> (d_sem + d_syn)`
    q_w1: Vec<f32>,
    q_b1: Vec<f32>,
    q_w2: Vec<f32>,
    q_b2: Vec<f32>,

    /// 8スロット共通キー射影 (`d_sem x d_ctx`)
    slot_w: Vec<f32>,
    slot_b: Vec<f32>,

    /// 読み/送り条件付き FiLM ゲート (`d_sem x d_ctx`)
    film_w: Vec<f32>,
    film_b: Vec<f32>,

    /// Residual Fusion (`skip + MLP(fuse_in -> d_fuse_hidden -> 1)`)
    f_skip: [f32; FUSION_IN_DIM],
    f_w1: Vec<f32>,
    f_b1: Vec<f32>,
    f_w2: Vec<f32>,
    f_b2: f32,
}

impl NeuralReranker {
    pub fn load(path: &Path) -> io::Result<Self> {
        let f = File::open(path)?;
        Self::read_model(BufReader::new(f))
    }

    fn read_model(mut r: impl Read) -> io::Result<Self> {
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)?;
        let file_fuse_in = if &magic == MAGIC_V10 {
            FUSION_IN_DIM
        } else if &magic == MAGIC_V9 {
            LEGACY_FUSION_IN_DIM
        } else if &magic == MAGIC_V8 {
            46usize
        } else if &magic == MAGIC_V7 {
            40usize
        } else if &magic == MAGIC_V6 {
            38usize
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid SZSK0006/0007/0008/0009/0010 magic: {:?}", magic),
            ));
        };
        let bilingual_aware = &magic == MAGIC_V9 || &magic == MAGIC_V10;
        let rich_left_context = &magic == MAGIC_V10;
        let fuse_in = if rich_left_context { FUSION_IN_DIM } else { LEGACY_FUSION_IN_DIM };

        let ctx_buckets = read_u32(&mut r)? as usize;
        let cand_buckets = read_u32(&mut r)? as usize;
        let d_ctx = read_u32(&mut r)? as usize;
        let d_q_hidden = read_u32(&mut r)? as usize;
        let d_sem = read_u32(&mut r)? as usize;
        let d_syn = read_u32(&mut r)? as usize;
        let d_fuse_hidden = read_u32(&mut r)? as usize;

        const MAX_BUCKETS: usize = 4_194_304;
        if ctx_buckets == 0
            || cand_buckets == 0
            || ctx_buckets > MAX_BUCKETS
            || cand_buckets > MAX_BUCKETS
            || d_ctx == 0
            || d_sem == 0
            || d_q_hidden == 0
            || d_fuse_hidden == 0
            || d_ctx > MAX_STACK_D
            || d_sem + d_syn > MAX_STACK_D
            || d_q_hidden > 256
            || d_fuse_hidden > 128
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "SZSK header dimensions exceed safety bounds",
            ));
        }

        let d_cand = d_sem + d_syn;
        let q_in = 3 * d_ctx;

        let ctx_emb_q = read_i8_vec(&mut r, ctx_buckets * d_ctx)?;
        let ctx_emb_scale = read_f32_vec(&mut r, ctx_buckets)?;
        let ctx_sal = read_f32_vec(&mut r, ctx_buckets)?;

        let cand_emb_q = read_i8_vec(&mut r, cand_buckets * d_cand)?;
        let cand_emb_scale = read_f32_vec(&mut r, cand_buckets)?;

        let nsw = read_f32_vec(&mut r, 4)?;
        let fsw = read_f32_vec(&mut r, 4)?;
        let near_slot_w = [nsw[0], nsw[1], nsw[2], nsw[3]];
        let far_slot_w = [fsw[0], fsw[1], fsw[2], fsw[3]];

        let q_w1 = read_f32_vec(&mut r, d_q_hidden * q_in)?;
        let q_b1 = read_f32_vec(&mut r, d_q_hidden)?;
        let q_w2 = read_f32_vec(&mut r, d_cand * d_q_hidden)?;
        let q_b2 = read_f32_vec(&mut r, d_cand)?;

        let slot_w = read_f32_vec(&mut r, d_sem * d_ctx)?;
        let slot_b = read_f32_vec(&mut r, d_sem)?;

        let film_w = read_f32_vec(&mut r, d_sem * d_ctx)?;
        let film_b = read_f32_vec(&mut r, d_sem)?;

        let f_skip_vec = read_f32_vec(&mut r, file_fuse_in)?;
        let mut f_skip = [0.0f32; FUSION_IN_DIM];
        f_skip[..file_fuse_in].copy_from_slice(&f_skip_vec);

        let raw_f_w1 = read_f32_vec(&mut r, d_fuse_hidden * file_fuse_in)?;
        let f_w1 = if file_fuse_in == fuse_in {
            raw_f_w1
        } else {
            let mut padded = vec![0.0f32; d_fuse_hidden * fuse_in];
            for row in 0..d_fuse_hidden {
                padded[row * fuse_in..row * fuse_in + file_fuse_in]
                    .copy_from_slice(&raw_f_w1[row * file_fuse_in..(row + 1) * file_fuse_in]);
            }
            padded
        };
        let f_b1 = read_f32_vec(&mut r, d_fuse_hidden)?;
        let f_w2 = read_f32_vec(&mut r, d_fuse_hidden)?;
        let f_b2 = read_f32_vec(&mut r, 1)?[0];

        Ok(Self {
            ctx_buckets,
            cand_buckets,
            d_ctx,
            d_q_hidden,
            d_sem,
            d_syn,
            d_fuse_hidden,
            bilingual_aware,
            rich_left_context,
            ctx_emb_q,
            ctx_emb_scale,
            ctx_sal,
            cand_emb_q,
            cand_emb_scale,
            near_slot_w,
            far_slot_w,
            q_w1,
            q_b1,
            q_w2,
            q_b2,
            slot_w,
            slot_b,
            film_w,
            film_b,
            f_skip,
            f_w1,
            f_b1,
            f_w2,
            f_b2,
        })
    }

    #[inline]
    pub fn is_bilingual_aware(&self) -> bool {
        self.bilingual_aware
    }

    pub fn estimated_memory_bytes(&self) -> usize {
        self.ctx_emb_q.len()
            + self.cand_emb_q.len()
            + (self.ctx_emb_scale.len()
                + self.ctx_sal.len()
                + self.cand_emb_scale.len()
                + 8
                + self.q_w1.len()
                + self.q_b1.len()
                + self.q_w2.len()
                + self.q_b2.len()
                + self.slot_w.len()
                + self.slot_b.len()
                + self.film_w.len()
                + self.film_b.len()
                + FUSION_IN_DIM
                + self.f_w1.len()
                + self.f_b1.len()
                + self.f_w2.len()
                + 1)
                * 4
    }

    /// ゼロアロケーション＆AVX2+FMA 推論で候補集合（最大 64 件）のスコアを算出する。
    #[allow(clippy::too_many_arguments)]
    pub fn score_candidates(
        &self,
        left_context: &str,
        global_context: &[&str],
        reading: &str,
        okuri: Option<&str>,
        candidates: &[Candidate],
        stats: &[CandidateStats],
        collocs: &[CollocScore],
        sems: &[SemScore],
        history: &[HistorySignals],
    ) -> Vec<f32> {
        let k = candidates.len().min(MAX_STACK_K);
        if k == 0 {
            return Vec::new();
        }

        let d_ctx = self.d_ctx;
        let d_sem = self.d_sem;
        let d_syn = self.d_syn;
        let d_cand = d_sem + d_syn;

        // 1. ゼロアロケーション 8スロット + 読み/送り 特徴抽出＆Saliency INT8 SIMD プーリング
        let qf = extract_query_features_stack(
            left_context,
            global_context,
            reading,
            okuri,
            self.ctx_buckets,
        );
        let left_morph = self.rich_left_context.then(|| LeftMorphFeatures::new(left_context));
        let fuse_in = if self.rich_left_context { FUSION_IN_DIM } else { LEGACY_FUSION_IN_DIM };

        let mut slot_vecs = [[0.0f32; MAX_STACK_D]; NUM_CTX_SLOTS];
        let mut slot_nonempty = [false; NUM_CTX_SLOTS];
        for m in 0..NUM_CTX_SLOTS {
            let len = qf.slot_lens[m];
            if len > 0 {
                slot_nonempty[m] = true;
                pool_int8_sal(
                    &self.ctx_emb_q,
                    &self.ctx_emb_scale,
                    &self.ctx_sal,
                    d_ctx,
                    &qf.slot_ids[m][..len],
                    &mut slot_vecs[m][..d_ctx],
                );
            }
        }
        let mut rd_vec = [0.0f32; MAX_STACK_D];
        pool_int8_sal(
            &self.ctx_emb_q,
            &self.ctx_emb_scale,
            &self.ctx_sal,
            d_ctx,
            &qf.rd_ids[..qf.rd_len],
            &mut rd_vec[..d_ctx],
        );

        // 2. Factored Global Query: [near_mix, far_mix, rd_vec] (長さ 3 * d_ctx)
        let mut q_in = [0.0f32; 3 * MAX_STACK_D];
        for m in 0..4 {
            if slot_nonempty[m] {
                let w = self.near_slot_w[m];
                for j in 0..d_ctx {
                    q_in[j] += w * slot_vecs[m][j];
                }
            }
            if slot_nonempty[m + 4] {
                let w = self.far_slot_w[m];
                for j in 0..d_ctx {
                    q_in[d_ctx + j] += w * slot_vecs[m + 4][j];
                }
            }
        }
        q_in[2 * d_ctx..3 * d_ctx].copy_from_slice(&rd_vec[..d_ctx]);

        let mut q_hid = [0.0f32; 256];
        linear_relu(
            &self.q_w1,
            &self.q_b1,
            &q_in[..3 * d_ctx],
            &mut q_hid[..self.d_q_hidden],
        );
        let mut q_vec = [0.0f32; MAX_STACK_D];
        linear_plain(
            &self.q_w2,
            &self.q_b2,
            &q_hid[..self.d_q_hidden],
            &mut q_vec[..d_cand],
        );

        let q_sem = &q_vec[..d_sem];
        let q_syn = &q_vec[d_sem..d_cand];
        let inv_sqrt_sem = 1.0 / (d_sem as f32).sqrt();
        let inv_sqrt_syn = 1.0 / (d_syn as f32).sqrt();

        // 3. 読み/送り条件付き FiLM ゲート & 非空スロットのキー射影
        let mut film_gate = [0.0f32; MAX_STACK_D];
        linear_plain(&self.film_w, &self.film_b, &rd_vec[..d_ctx], &mut film_gate[..d_sem]);
        for v in &mut film_gate[..d_sem] {
            *v = 1.0 + v.tanh();
        }

        let mut slot_keys = [[0.0f32; MAX_STACK_D]; NUM_CTX_SLOTS];
        for m in 0..NUM_CTX_SLOTS {
            if slot_nonempty[m] {
                linear_plain(
                    &self.slot_w,
                    &self.slot_b,
                    &slot_vecs[m][..d_ctx],
                    &mut slot_keys[m][..d_sem],
                );
                for j in 0..d_sem {
                    slot_keys[m][j] *= film_gate[j];
                }
            }
        }

        // 4. Candidate Embedding + Bi-Encoder + FiLM 8-Slot Direct Cross-Match
        let mut s_sem = [0.0f32; MAX_STACK_K];
        let mut s_syn = [0.0f32; MAX_STACK_K];
        let mut s_max_slot = [0.0f32; MAX_STACK_K];
        let mut s_lse_slot = [0.0f32; MAX_STACK_K];
        let mut s_near_slot = [0.0f32; MAX_STACK_K];

        let mut c_buf = [0.0f32; MAX_STACK_D];
        let mut c_ids = [0u32; 40];

        for i in 0..k {
            let cid_len =
                extract_candidate_features_stack(&candidates[i], self.cand_buckets, &mut c_ids);
            pool_int8_mean(
                &self.cand_emb_q,
                &self.cand_emb_scale,
                d_cand,
                &c_ids[..cid_len],
                &mut c_buf[..d_cand],
            );
            let c_sem = &c_buf[..d_sem];
            let c_syn = &c_buf[d_sem..d_cand];
            s_sem[i] = dot_f32(q_sem, c_sem) * inv_sqrt_sem;
            s_syn[i] = dot_f32(q_syn, c_syn) * inv_sqrt_syn;

            let mut max_v = f32::NEG_INFINITY;
            let mut near_v = f32::NEG_INFINITY;
            let mut slot_scores = [0.0f32; NUM_CTX_SLOTS];
            let mut active = 0usize;
            for m in 0..NUM_CTX_SLOTS {
                if slot_nonempty[m] {
                    let v = dot_f32(&slot_keys[m][..d_sem], c_sem) * inv_sqrt_sem;
                    slot_scores[active] = v;
                    active += 1;
                    if v > max_v {
                        max_v = v;
                    }
                    if m < 2 && v > near_v {
                        near_v = v;
                    }
                }
            }
            if active > 0 {
                let mut sum_exp = 0.0f32;
                for &v in &slot_scores[..active] {
                    sum_exp += (v - max_v).exp();
                }
                s_max_slot[i] = max_v;
                s_lse_slot[i] = max_v + sum_exp.ln() - (active as f32).ln();
                s_near_slot[i] = if near_v.is_finite() { near_v } else { 0.0 };
            }
        }

        // 5. Sibling Contrast 統計
        let inv_k = 1.0 / k as f32;
        let mean_sem = s_sem[..k].iter().sum::<f32>() * inv_k;
        let mean_syn = s_syn[..k].iter().sum::<f32>() * inv_k;
        let max_sem = s_sem[..k].iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let max_syn = s_syn[..k].iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let mean_mslot = s_max_slot[..k].iter().sum::<f32>() * inv_k;
        let max_mslot = s_max_slot[..k]
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        let max_lse = s_lse_slot[..k]
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        let max_near = s_near_slot[..k]
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);

        let max_sf = stats[..k].iter().map(|s| s.surf_freq).fold(0.0f32, f32::max);
        let max_bi = stats[..k].iter().map(|s| s.left_bi).fold(0.0f32, f32::max);
        let max_ju = stats[..k].iter().map(|s| s.joined_uni).fold(0.0f32, f32::max);
        let max_cn = collocs[..k]
            .iter()
            .map(|c| c.near_max_pmi)
            .fold(0.0f32, f32::max);
        let max_cm = collocs[..k]
            .iter()
            .map(|c| c.max_pmi)
            .fold(0.0f32, f32::max);
        let max_cs = collocs[..k]
            .iter()
            .map(|c| c.top3_sum_pmi)
            .fold(0.0f32, f32::max);
        let max_sn = sems[..k]
            .iter()
            .map(|s| s.near_max)
            .fold(f32::NEG_INFINITY, f32::max);
        let max_sa = sems[..k]
            .iter()
            .map(|s| s.any_max)
            .fold(f32::NEG_INFINITY, f32::max);
        let max_sm = sems[..k]
            .iter()
            .map(|s| s.ctx_mean)
            .fold(f32::NEG_INFINITY, f32::max);

        // 6. 52次元 Residual Fusion (skip + MLP) — 46..52 は EnglishDict 候補専用 (純日本語は 0.0 で完全分布一致)
        let kanji_cache = KanjiReuseCache::new(left_context, global_context);
        let left_ascii_cue = left_has_ascii_cue(left_context);
        let left_kata_cue = left_has_katakana_cue(left_context);
        let mut scores = Vec::with_capacity(k);
        let mut f_hid = [0.0f32; 128];
        for i in 0..k {
            let cand = &candidates[i];
            let st = stats[i];
            let cl = collocs[i];
            let sm = sems.get(i).copied().unwrap_or_default();
            let h = history.get(i).copied().unwrap_or_default();
            let surf_len = (cand.surface.chars().count().min(12) as f32) * (1.0 / 12.0);
            let (kr_near, kr_doc) = kanji_cache.score(&cand.surface);
            let is_en = cand.source == CandidateSource::EnglishDict;
            let (en_f0, en_f1, en_f2, en_f3, en_f4, en_f5) = if is_en {
                (
                    1.0,
                    cand.dict_prior,
                    if left_ascii_cue { 1.0 } else { 0.0 },
                    if left_kata_cue { 1.0 } else { 0.0 },
                    if is_canonical_or_mixed_case(&cand.surface) { 1.0 } else { 0.0 },
                    if cand.kind == CandidateKind::EnglishBroken { 1.0 } else { 0.0 },
                )
            } else {
                (0.0, 0.0, 0.0, 0.0, 0.0, 0.0)
            };

            let mut feat = [0.0; FUSION_IN_DIM];
            feat[..LEGACY_FUSION_IN_DIM].copy_from_slice(&[
                // 0..12: Neural Bi-Encoder + FiLM 8-Slot Cross-Match + Sibling Contrasts
                s_sem[i],
                s_syn[i],
                s_sem[i] - mean_sem,
                s_syn[i] - mean_syn,
                s_sem[i] - max_sem,
                s_syn[i] - max_syn,
                s_max_slot[i],
                s_max_slot[i] - mean_mslot,
                s_max_slot[i] - max_mslot,
                s_lse_slot[i],
                s_lse_slot[i] - max_lse,
                s_near_slot[i] - max_near,
                // 12..26: Statistical Priors + Near/Far Skip-Collocation PPMI
                cand.dict_prior,
                st.surf_freq,
                st.surf_freq - max_sf,
                st.stem_freq,
                st.left_bi,
                st.left_bi - max_bi,
                st.joined_uni,
                st.joined_uni - max_ju,
                cl.near_max_pmi,
                cl.near_max_pmi - max_cn,
                cl.max_pmi,
                cl.max_pmi - max_cm,
                cl.top3_sum_pmi,
                cl.top3_sum_pmi - max_cs,
                // 26..35: Morphological & Script Features
                if cand.kind == CandidateKind::OkuriAri { 1.0 } else { 0.0 },
                if cand.is_explicit_okuri { 1.0 } else { 0.0 },
                if cand.kind == CandidateKind::SingleKanji { 1.0 } else { 0.0 },
                if cand.kind == CandidateKind::ProperNoun { 1.0 } else { 0.0 },
                if cand.kind == CandidateKind::KanaFallback { 1.0 } else { 0.0 },
                if is_symbol_only(&cand.surface) { 1.0 } else { 0.0 },
                if is_katakana_only(&cand.surface) { 1.0 } else { 0.0 },
                if is_kanji_only(&cand.surface) { 1.0 } else { 0.0 },
                if is_hiragana_only(&cand.surface) { 1.0 } else { 0.0 },
                // 35..46: Length, History, Context Kanji Reuse & Pretrained Ruri-v3 Semantic Sim
                surf_len,
                h.mru_score + 0.5 * h.doc_repeat_score,
                if cand.source == CandidateSource::UserDict {
                    1.0
                } else {
                    h.correction_delta
                },
                kr_near,
                kr_doc,
                sm.near_max,
                if max_sn.is_finite() { sm.near_max - max_sn } else { 0.0 },
                sm.any_max,
                if max_sa.is_finite() { sm.any_max - max_sa } else { 0.0 },
                sm.ctx_mean,
                if max_sm.is_finite() { sm.ctx_mean - max_sm } else { 0.0 },
                // 46..52: Unified Bilingual Features (0.0 for all pure-Japanese candidates)
                en_f0,
                en_f1,
                en_f2,
                en_f3,
                en_f4,
                en_f5,
            ]);
            if let Some(left_morph) = &left_morph {
                feat[LEGACY_FUSION_IN_DIM..].copy_from_slice(&left_morph.candidate_features(cand));
            }
            let feat = &feat[..fuse_in];

            let skip = dot_f32(&self.f_skip[..fuse_in], feat);
            linear_relu(&self.f_w1, &self.f_b1, feat, &mut f_hid[..self.d_fuse_hidden]);
            let out = skip + dot_f32(&self.f_w2, &f_hid[..self.d_fuse_hidden]) + self.f_b2;
            scores.push(out);
        }

        scores
    }
}

#[inline]
pub fn left_has_ascii_cue(left_context: &str) -> bool {
    left_context
        .chars()
        .rev()
        .take(20)
        .any(|c| c.is_ascii_alphabetic() || matches!(c, '_' | '/' | ':' | '+' | '#'))
}

#[inline]
pub fn left_has_katakana_cue(left_context: &str) -> bool {
    left_context
        .chars()
        .rev()
        .take(14)
        .any(crate::dict::is_katakana)
}

#[inline]
pub fn is_canonical_or_mixed_case(surface: &str) -> bool {
    let mut has_upper = false;
    let mut has_lower = false;
    let mut non_initial_upper = false;
    for (idx, ch) in surface.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            has_upper = true;
            if idx > 0 {
                non_initial_upper = true;
            }
        } else if ch.is_ascii_lowercase() {
            has_lower = true;
        }
    }
    // Acronyms (AI, API, VS, LINE) or CamelCase (GitHub, TypeScript, NixOS)
    (has_upper && !has_lower && surface.len() >= 2) || non_initial_upper
}

#[inline]
fn pool_int8_sal(
    table: &[i8],
    scales: &[f32],
    sal: &[f32],
    dim: usize,
    ids: &[u32],
    out: &mut [f32],
) {
    out.fill(0.0);
    if ids.is_empty() {
        return;
    }
    let mut w_sum = 0.0f32;
    for &raw_id in ids {
        let id = raw_id as usize;
        let w = sal[id];
        w_sum += w;
        let ws = w * scales[id];
        let row = &table[id * dim..(id + 1) * dim];
        add_i8_scaled(out, row, ws);
    }
    let inv = 1.0 / (w_sum + 1e-6);
    for v in out.iter_mut() {
        *v *= inv;
    }
}

#[inline]
fn pool_int8_mean(table: &[i8], scales: &[f32], dim: usize, ids: &[u32], out: &mut [f32]) {
    out.fill(0.0);
    if ids.is_empty() {
        return;
    }
    for &raw_id in ids {
        let id = raw_id as usize;
        let row = &table[id * dim..(id + 1) * dim];
        add_i8_scaled(out, row, scales[id]);
    }
    let inv = 1.0 / (ids.len() as f32);
    for v in out.iter_mut() {
        *v *= inv;
    }
}

fn read_u32<R: Read>(r: &mut R) -> io::Result<u32> {
    let mut buf = [0u8; 4];
    r.read_exact(&mut buf)?;
    Ok(u32::from_le_bytes(buf))
}

fn read_i8_vec<R: Read>(r: &mut R, len: usize) -> io::Result<Vec<i8>> {
    let mut bytes = vec![0u8; len];
    r.read_exact(&mut bytes)?;
    Ok(bytes.into_iter().map(|b| b as i8).collect())
}

fn read_f32_vec<R: Read>(r: &mut R, len: usize) -> io::Result<Vec<f32>> {
    let mut bytes = vec![0u8; len * 4];
    r.read_exact(&mut bytes)?;
    let mut out = Vec::with_capacity(len);
    for chunk in bytes.chunks_exact(4) {
        out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model_bytes(magic: &[u8; 8], width: usize) -> Vec<u8> {
        let mut bytes = magic.to_vec();
        for dim in [1u32, 1, 1, 1, 1, 1, 2] {
            bytes.extend(dim.to_le_bytes());
        }
        // Two embedding tables and the float weights before fusion.
        bytes.extend([0; 1 + 8 + 2 + 4 + 20 * 4]);
        for weight in [1.0f32, 2.0, 3.0] {
            for _ in 0..width {
                bytes.extend(weight.to_le_bytes());
            }
        }
        bytes.extend([0; 5 * 4]);
        bytes
    }

    #[test]
    fn loads_new_and_legacy_fusion_widths() {
        for (magic, width) in [
            (MAGIC_V6, 38),
            (MAGIC_V7, 40),
            (MAGIC_V8, 46),
            (MAGIC_V9, 52),
            (MAGIC_V10, 64),
        ] {
            let model = NeuralReranker::read_model(model_bytes(magic, width).as_slice()).unwrap();
            assert_eq!(model.bilingual_aware, width >= 52);
            assert_eq!(model.rich_left_context, width == 64);
            let stride = width.max(52);
            assert_eq!(model.f_skip[..width], vec![1.0; width]);
            assert!(model.f_skip[width..].iter().all(|&value| value == 0.0));
            assert_eq!(model.f_w1.len(), 2 * stride);
            for (row, value) in model.f_w1.chunks_exact(stride).zip([2.0, 3.0]) {
                assert_eq!(row[..width], vec![value; width]);
                assert!(row[width..].iter().all(|&value| value == 0.0));
            }
        }
    }

    #[test]
    fn rejects_invalid_magic_and_truncated_rich_weights() {
        let invalid = NeuralReranker::read_model(&b"SZSK9999"[..]).unwrap_err();
        assert_eq!(invalid.kind(), io::ErrorKind::InvalidData);
        let bytes = model_bytes(MAGIC_V10, 52);
        let truncated = NeuralReranker::read_model(bytes.as_slice()).unwrap_err();
        assert_eq!(truncated.kind(), io::ErrorKind::UnexpectedEof);
    }
}
