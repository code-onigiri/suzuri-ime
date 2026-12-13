//! SKK 向けセッション履歴・文書内再出・文脈付き訂正記憶。
//!
//! - MRU (Most Recently Used): SKK ユーザーの指の記憶を尊重。
//! - 文書内再出 (`doc_repeat`): 同一文書 / 直近グローバル文脈に出た語を優先。
//! - 文脈付き訂正記憶 (`CorrectionMemory`): 誤候補を訂正した直後の左文脈を記憶し、取り消しも可能。

use std::collections::{HashMap, VecDeque};

use crate::features::context_signature;

#[derive(Debug, Clone, Copy, Default)]
pub struct HistorySignals {
    /// MRU スコア `[0.0, 1.0]`（直近確定した候補ほど 1.0 に近い）
    pub mru_score: f32,
    /// 文書内再出スコア `[0.0, 1.0]`
    pub doc_repeat_score: f32,
    /// 文脈付き訂正デルタ `[-1.0, 1.0]`（正: 訂正で選ばれた、負: 訂正で却下された）
    pub correction_delta: f32,
    /// 同一読みで直前に明示選択された直近1位か
    pub is_immediate_mru: bool,
}

#[derive(Debug, Clone)]
struct CorrectionEvent {
    key: String,
    ctx_sig: [u64; 4],
    chosen: String,
    rejected: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SessionHistory {
    /// `key (reading + optional okuri head)` -> MRU 順の表記リスト（先頭が最新）
    mru_by_key: HashMap<String, VecDeque<String>>,
    /// 現在文書で確定した語（新しい順）
    doc_surfaces: VecDeque<String>,
    /// 文脈付き訂正ログ（Undo 対応のため Vec で末尾管理）
    corrections: Vec<CorrectionEvent>,
    max_mru_per_key: usize,
    max_doc_surfaces: usize,
    max_corrections: usize,
}

impl Default for SessionHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionHistory {
    pub fn new() -> Self {
        Self {
            mru_by_key: HashMap::new(),
            doc_surfaces: VecDeque::with_capacity(256),
            corrections: Vec::with_capacity(128),
            max_mru_per_key: 16,
            max_doc_surfaces: 256,
            max_corrections: 256,
        }
    }

    /// 文書切り替え時に文書内既出履歴のみリセット（MRU / 訂正記憶は保持）。
    pub fn reset_document(&mut self) {
        self.doc_surfaces.clear();
    }

    /// 確定イベントを記録する。
    /// `top_predicted` が `chosen` と異なる場合は「訂正」として文脈付き訂正記憶にも残す。
    pub fn record_commit(
        &mut self,
        key: &str,
        left_context: &str,
        chosen: &str,
        top_predicted: Option<&str>,
    ) {
        if key.is_empty() || chosen.is_empty() {
            return;
        }
        // 1. MRU 更新
        let q = self.mru_by_key.entry(key.to_string()).or_default();
        if let Some(pos) = q.iter().position(|s| s == chosen) {
            q.remove(pos);
        }
        q.push_front(chosen.to_string());
        while q.len() > self.max_mru_per_key {
            q.pop_back();
        }

        // 2. 文書内再出ログ更新
        self.doc_surfaces.push_front(chosen.to_string());
        while self.doc_surfaces.len() > self.max_doc_surfaces {
            self.doc_surfaces.pop_back();
        }

        // 3. 訂正記憶（1位予想と異なる選択をした場合）
        let rejected = top_predicted
            .filter(|&pred| pred != chosen)
            .map(String::from);
        if rejected.is_some() {
            self.corrections.push(CorrectionEvent {
                key: key.to_string(),
                ctx_sig: context_signature(left_context),
                chosen: chosen.to_string(),
                rejected,
            });
            if self.corrections.len() > self.max_corrections {
                self.corrections.remove(0);
            }
        }
    }

    /// 直前の訂正イベントを取り消す（誤確定の巻き戻し用）。
    pub fn undo_last_correction(&mut self) -> bool {
        self.corrections.pop().is_some()
    }

    /// 候補に対する履歴シグナルを高速に算出する。
    pub fn query_signals(
        &self,
        key: &str,
        left_context: &str,
        global_context: &[&str],
        surface: &str,
    ) -> HistorySignals {
        let mut sig = HistorySignals::default();

        // 1. MRU
        if let Some(q) = self.mru_by_key.get(key)
            && let Some(pos) = q.iter().position(|s| s == surface)
        {
            sig.is_immediate_mru = pos == 0;
            sig.mru_score = 1.0 / (1.0 + 0.7 * pos as f32);
        }

        // 2. 文書内再出（2文字以上の語のみ対象にして単漢字ノイズを抑止）
        if surface.chars().count() >= 2 {
            if let Some(pos) = self.doc_surfaces.iter().position(|s| s == surface) {
                sig.doc_repeat_score = 1.0 / (1.0 + 0.05 * pos as f32);
            } else if left_context.contains(surface)
                || global_context.iter().any(|g| g.contains(surface))
            {
                sig.doc_repeat_score = 0.85;
            }
        }

        // 3. 文脈付き訂正記憶
        if !self.corrections.is_empty() {
            let cur_sig = context_signature(left_context);
            let mut delta = 0.0f32;
            for ev in self.corrections.iter().rev() {
                if ev.key != key {
                    continue;
                }
                let sim = signature_similarity(&cur_sig, &ev.ctx_sig);
                if sim <= 0.0 {
                    continue;
                }
                if ev.chosen == surface {
                    delta += sim;
                } else if ev.rejected.as_deref() == Some(surface) {
                    delta -= 0.7 * sim;
                }
            }
            sig.correction_delta = delta.clamp(-1.0, 1.0);
        }

        sig
    }
}

#[inline]
fn signature_similarity(a: &[u64; 4], b: &[u64; 4]) -> f32 {
    let mut hits = 0u32;
    let mut non_zero = 0u32;
    for i in 0..4 {
        if a[i] != 0 {
            non_zero += 1;
            if a[i] == b[i] {
                hits += 1;
            }
        }
    }
    if non_zero == 0 {
        0.25
    } else {
        hits as f32 / non_zero as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mru_doc_repeat_and_correction_undo() {
        let mut hist = SessionHistory::new();
        hist.record_commit("こうせい", "サーバーの負荷を分散する", "構成", Some("校正"));

        let s_good = hist.query_signals("こうせい", "サーバーの負荷を分散する", &[], "構成");
        let s_bad = hist.query_signals("こうせい", "サーバーの負荷を分散する", &[], "校正");
        assert!(s_good.is_immediate_mru);
        assert!(s_good.mru_score > 0.99);
        assert!(s_good.doc_repeat_score > 0.9);
        assert!(s_good.correction_delta > 0.5);
        assert!(s_bad.correction_delta < -0.3);

        assert!(hist.undo_last_correction());
        let s_after = hist.query_signals("こうせい", "サーバーの負荷を分散する", &[], "構成");
        assert_eq!(s_after.correction_delta, 0.0);
    }
}
