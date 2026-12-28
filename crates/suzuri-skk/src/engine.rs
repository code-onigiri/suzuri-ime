//! 統合 SKK 変換エンジン (`SuzuriSkkEngine`) — 2段ファネル (`Top-24` 集中 NN 評価) 対応。

use crate::colloc::{CollocScore, CollocTable};
use crate::dict::{Candidate, CandidateKind, CandidateSource, SkkDict, apply_order};
use crate::features::is_symbol_only;
use crate::freq::{CandidateStats, LeftTailCache};
use crate::history::{CommitRecord, HistorySignals, SessionHistory};
use crate::model::NeuralReranker;
use crate::sem::SemScore;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// 候補生成の最大件数
    pub max_candidates: usize,
    /// Stage-2 NN リランカーへ通す上位候補件数（<= 0.2 ms p99 保証のため 24 を既定）
    pub neural_top_k: usize,
    /// 送り省略モードをデフォルト許可するか
    pub allow_implicit_okuri: bool,
    /// ユーザー履歴 (MRU) を NN スコアへ上乗せする強さ（文脈尊重のため控えめ）
    pub w_mru: f32,
    /// 文書内再出ブースト
    pub w_doc_repeat: f32,
    /// 文脈付き訂正記憶の優先度
    pub w_correction: f32,
    /// ユーザー辞書登録語へのベース加点
    pub w_user_dict: f32,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            max_candidates: 48,
            neural_top_k: 24,
            allow_implicit_okuri: true,
            w_mru: 0.45,
            w_doc_repeat: 0.70,
            w_correction: 3.50,
            w_user_dict: 1.50,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ConvertRequest<'a> {
    pub left_context: &'a str,
    pub global_context: &'a [&'a str],
    pub reading: &'a str,
    pub okuri: Option<&'a str>,
    pub allow_implicit_okuri: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct RankedCandidate {
    pub candidate: Candidate,
    pub total_score: f32,
    pub neural_score: f32,
    pub history: HistorySignals,
}

pub struct SuzuriSkkEngine {
    pub dict: SkkDict,
    pub model: Option<NeuralReranker>,
    /// 任意のアンサンブル補助モデル `(model, weight)`。`model` (重み 1.0) と加算平均される。
    pub extra_models: Vec<(NeuralReranker, f32)>,
    pub history: SessionHistory,
    pub config: EngineConfig,
}

impl SuzuriSkkEngine {
    pub fn new(dict: SkkDict, model: Option<NeuralReranker>, config: EngineConfig) -> Self {
        Self {
            dict,
            model,
            extra_models: Vec::new(),
            history: SessionHistory::new(),
            config,
        }
    }

    pub fn add_ensemble_model(&mut self, model: NeuralReranker, weight: f32) {
        self.extra_models.push((model, weight));
    }

    /// 変換を実行してスコア降順の候補リストを返す。
    pub fn convert(&self, req: &ConvertRequest<'_>) -> Vec<RankedCandidate> {
        self.convert_with_extra_candidates(req, Vec::new())
    }

    /// 日本語辞書候補と外部追加候補（Meltype 日英・タイポ補正等）を同一の `SZSK0009` NN リランカーで統一評価する。
    pub fn convert_with_extra_candidates(
        &self,
        req: &ConvertRequest<'_>,
        extra_cands: Vec<Candidate>,
    ) -> Vec<RankedCandidate> {
        let allow_implicit = req
            .allow_implicit_okuri
            .unwrap_or(self.config.allow_implicit_okuri);
        let mut cands = if req.reading.is_empty() {
            Vec::new()
        } else {
            self.dict.generate_candidates(
                req.reading,
                req.okuri,
                allow_implicit,
                self.config.max_candidates,
            )
        };
        for ec in extra_cands {
            if !cands.iter().any(|c| c.surface == ec.surface) {
                cands.push(ec);
            }
        }
        if cands.is_empty() {
            return Vec::new();
        }

        let hist_key = make_history_key(req.reading, req.okuri);
        let history = self.history.prepare_query(&hist_key, req.left_context, req.global_context);
        let mut hist_signals: Vec<_> = cands.iter().map(|c| history(&c.surface)).collect();

        let left_tails = LeftTailCache::new(req.left_context);
        let mut stats: Vec<CandidateStats> = cands
            .iter()
            .map(|c| {
                self.dict
                    .freq
                    .candidate_stats_cached(&left_tails, &c.surface, &c.stem)
            })
            .collect();

        let use_sem = self.model.is_some() && !self.dict.sem.is_empty();
        let cues = if !self.dict.colloc.is_empty() || use_sem {
            CollocTable::extract_left_cues(req.left_context, req.global_context)
        } else {
            Default::default()
        };

        let mut collocs: Vec<CollocScore> = if !self.dict.colloc.is_empty() {
            cands
                .iter()
                .map(|c| self.dict.colloc.score_candidate(&cues, &c.surface, &c.stem))
                .collect()
        } else {
            vec![CollocScore::default(); cands.len()]
        };

        let nn_k = self.config.neural_top_k.clamp(1, crate::model::MAX_STACK_K).min(cands.len());
        // When all candidates reach the NN, the statistical ranking is never consumed.
        let stat_cands: &[Candidate] = if self.model.is_some() && nn_k == cands.len() {
            &[]
        } else {
            &cands
        };
        let mut scores: Vec<f32> = stat_cands
            .iter()
            .zip(&stats)
            .zip(&collocs)
            .zip(&hist_signals)
            .map(|(((c, st), cl), h)| {
                let sym_pen = if is_symbol_only(&c.surface) { -1.2 } else { 0.0 };
                let user_b = if c.source == CandidateSource::UserDict {
                    2.0
                } else if c.source == CandidateSource::EnglishDict {
                    // Ensure bilingual English candidates survive the Stage-1 Top-24 funnel into Stage-2 NN!
                    if c.kind == CandidateKind::EnglishBroken { 4.0 } else { 1.6 }
                } else {
                    0.0
                };
                user_b
                    + 1.8 * st.surf_freq
                    + 0.25 * st.stem_freq
                    + 1.3 * st.left_bi
                    + 1.5 * st.joined_uni
                    + 1.8 * cl.near_max_pmi
                    + 1.6 * cl.max_pmi
                    + 1.0 * cl.top3_sum_pmi
                    + 0.65 * c.dict_prior
                    + sym_pen
                    + self.config.w_mru * h.mru_score
                    + self.config.w_correction * h.correction_delta
            })
            .collect();

        if let Some(model) = &self.model {
            if cands.len() > nn_k {
                let mut order: Vec<usize> = (0..cands.len()).collect();
                order.select_nth_unstable_by(nn_k, |&a, &b| {
                    scores[b].partial_cmp(&scores[a]).unwrap_or(std::cmp::Ordering::Equal)
                });
                apply_order(&mut order, |a, b| {
                    cands.swap(a, b);
                    stats.swap(a, b);
                    collocs.swap(a, b);
                    hist_signals.swap(a, b);
                    scores.swap(a, b);
                });
            }

            let top = &cands[..nn_k];
            let sems: Vec<_> = if use_sem {
                let cache = self.dict.sem.prepare_query(&cues);
                top.iter()
                    .map(|c| self.dict.sem.score_candidate(&cache, &c.surface, &c.stem))
                    .collect()
            } else {
                vec![SemScore::default(); nn_k]
            };
            let neural = self.score_with_ensemble(
                model, req, top, &stats[..nn_k], &collocs[..nn_k], &sems, &[],
            );
            if scores.is_empty() {
                scores = neural;
            } else {
                let min_top = neural.iter().copied().fold(f32::INFINITY, f32::min);
                scores[..nn_k].copy_from_slice(&neural);
                for score in &mut scores[nn_k..] {
                    *score = min_top - 5.0 + 0.1 * *score;
                }
            }
        }

        // 辞書に明示エントリ (dict_prior >= 0.95) がある場合、コーパス頻度ゼロの自動カナフォールバック
        // （例: 「シンニーサ」vs「新NISA」、「チャットジーピーティー」vs「ChatGPT」）が誤って1位を奪うのを防ぐ。
        let has_strong_dict_entry = cands.iter().any(|c| {
            (c.source != CandidateSource::Fallback && c.dict_prior >= 0.95)
                || (c.source == CandidateSource::EnglishDict && c.dict_prior >= 0.45)
        });

        let mut ranked: Vec<RankedCandidate> = cands
            .into_iter()
            .zip(scores)
            .zip(stats)
            .zip(hist_signals)
            .map(|(((candidate, neural_score), st), history)| {
                let user_bonus = if candidate.source == CandidateSource::UserDict {
                    self.config.w_user_dict
                } else {
                    0.0
                };
                let oov_fb_pen = if has_strong_dict_entry
                    && candidate.kind == CandidateKind::KanaFallback
                    && st.surf_freq == 0.0
                    && st.left_bi == 0.0
                {
                    -4.0
                } else {
                    0.0
                };
                let total_score = if self.model.is_some() {
                    neural_score
                        + user_bonus
                        + oov_fb_pen
                        + self.config.w_mru * history.mru_score
                        + self.config.w_doc_repeat * history.doc_repeat_score
                        + self.config.w_correction * history.correction_delta
                } else {
                    neural_score + oov_fb_pen
                };
                RankedCandidate {
                    candidate,
                    total_score,
                    neural_score,
                    history,
                }
            })
            .collect();

        ranked.sort_by(|a, b| {
            b.total_score
                .partial_cmp(&a.total_score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        ranked
    }

    pub fn commit(
        &mut self,
        reading: &str,
        okuri: Option<&str>,
        left_context: &str,
        chosen: &str,
        top_predicted: Option<&str>,
    ) -> Option<CommitRecord> {
        let key = make_history_key(reading, okuri);
        self.history
            .record_commit(&key, left_context, chosen, top_predicted)
    }

    pub fn undo_commit(&mut self, record: CommitRecord) -> bool {
        self.history.undo_commit(record)
    }

    pub fn undo_last_correction(&mut self) -> bool {
        self.history.undo_last_correction()
    }

    pub fn reset_document(&mut self) {
        self.history.reset_document();
    }

    #[allow(clippy::too_many_arguments)]
    fn score_with_ensemble(
        &self,
        primary: &NeuralReranker,
        req: &ConvertRequest<'_>,
        cands: &[Candidate],
        stats: &[CandidateStats],
        collocs: &[CollocScore],
        sems: &[SemScore],
        hist_signals: &[HistorySignals],
    ) -> Vec<f32> {
        let mut base = primary.score_candidates(
            req.left_context,
            req.global_context,
            req.reading,
            req.okuri,
            cands,
            stats,
            collocs,
            sems,
            hist_signals,
        );
        if self.extra_models.is_empty() {
            return base;
        }
        // 各モデルのロジットは定数シフト不変（Softmax）なので、平均ゼロに揃えてから加重平均する
        let center = |v: &mut [f32]| {
            if v.is_empty() {
                return;
            }
            let mean = v.iter().sum::<f32>() / (v.len() as f32);
            for x in v.iter_mut() {
                *x -= mean;
            }
        };
        center(&mut base);
        let mut w_sum = 1.0f32;
        for (m, w) in &self.extra_models {
            let mut s = m.score_candidates(
                req.left_context,
                req.global_context,
                req.reading,
                req.okuri,
                cands,
                stats,
                collocs,
                sems,
                hist_signals,
            );
            center(&mut s);
            for (b, x) in base.iter_mut().zip(&s) {
                *b += w * x;
            }
            w_sum += *w;
        }
        let inv = 1.0 / w_sum;
        for b in &mut base {
            *b *= inv;
        }
        base
    }
}

pub fn make_history_key(reading: &str, okuri: Option<&str>) -> String {
    match okuri.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ok) => format!("{reading}|{ok}"),
        None => reading.trim().to_string(),
    }
}
