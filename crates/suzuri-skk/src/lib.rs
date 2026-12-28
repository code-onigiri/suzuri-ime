//! `suzuri-skk`: `<1ms` Pure-Rust contextual neural reranker & dictionary engine for SKK.

pub mod colloc;
pub mod dict;
pub mod emoji;
pub mod engine;
pub mod english;
pub mod features;
pub mod freq;
pub mod history;
pub mod ja_en;
pub mod model;
pub mod sem;
pub mod simd;

pub use colloc::{CollocScore, CollocTable};
pub use dict::{Candidate, CandidateKind, CandidateSource, SkkDict};
pub use emoji::{EmojiEntry, EmojiItem, EmojiLexicon};
pub use engine::{ConvertRequest, EngineConfig, RankedCandidate, SuzuriSkkEngine};
pub use english::{EnglishEntry, EnglishLexicon};
pub use freq::FreqTable;
pub use history::{CommitRecord, HistorySignals, SessionHistory};
pub use ja_en::{JaEnEntry, JaEnLexicon};
pub use model::{
    NeuralReranker, is_canonical_or_mixed_case, left_has_ascii_cue, left_has_katakana_cue,
};
pub use sem::{SemScore, SemTable};

#[cfg(test)]
mod integration_tests {
    use super::*;

    #[test]
    fn engine_end_to_end_skk_and_history_override() {
        let skk = "\
;; okuri-ari entries.
おくr /送/贈/置/
;; okuri-nasi entries.
こうせい /校正/構成/更生/
";
        let dict = SkkDict::from_str_skk(skk);
        let mut engine = SuzuriSkkEngine::new(dict, None, EngineConfig::default());

        // 初期状態では辞書順先頭の「校正」が 1 位
        let req = ConvertRequest {
            left_context: "サーバーの負荷を分散する",
            global_context: &[],
            reading: "こうせい",
            okuri: None,
            allow_implicit_okuri: Some(true),
        };
        let first = engine.convert(&req);
        assert_eq!(first[0].candidate.surface, "校正");

        // ユーザーが「構成」を選択して確定 → 訂正記憶＋MRUで次回は「構成」が1位
        engine.commit("こうせい", None, req.left_context, "構成", Some("校正"));
        let second = engine.convert(&req);
        assert_eq!(second[0].candidate.surface, "構成");

        // ユーザー辞書追加語は最優先で登場
        engine.dict.add_user_word("すずり", "硯SKK", Some("自作IME"));
        let ureq = ConvertRequest {
            left_context: "新しいエンジンは",
            global_context: &[],
            reading: "すずり",
            okuri: None,
            allow_implicit_okuri: Some(true),
        };
        let ures = engine.convert(&ureq);
        assert_eq!(ures[0].candidate.surface, "硯SKK");
        assert_eq!(ures[0].candidate.source, CandidateSource::UserDict);
    }
}
