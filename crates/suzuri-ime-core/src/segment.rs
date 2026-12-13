//! Lightweight bunsetsu segmenter for Standard IME mode.
//!
//! - If the entire reading is a direct dictionary hit (okuri-nasi or implicit okuri-ari),
//!   returns a single segment immediately (zero overhead, exact `suzuri-skk` behavior).
//! - Otherwise, uses a compact DP over character boundaries backed by `SkkDict` lookups and
//!   common Japanese particles/auxiliaries so phrases like `しゃしんをとる` or `きょうはいいてんき`
//!   split cleanly into `["しゃしん", "を", "とる"]`, `["きょう", "は", "いい", "てんき"]`,
//!   then converts left-to-right so each segment receives the converted left context!

use suzuri_skk::{CandidateSource, ConvertRequest, RankedCandidate, SuzuriSkkEngine};

/// Common Japanese particles / auxiliary chunks that should stay hiragana when standing alone.
const PARTICLES: &[&str] = &[
    "は", "が", "を", "に", "へ", "で", "と", "も", "の", "や", "か", "よ", "ね", "な", "わ", "ぞ",
    "さ", "て", "ば", "し", "から", "まで", "より", "ほど", "だけ", "しか", "ばかり", "ながら",
    "ので", "のに", "けど", "けれど", "けれども", "です", "ます", "でした", "ました", "ません",
    "ない", "なかった", "ている", "ていた", "てる", "てた", "ください", "します", "した", "する",
    "して", "される", "された", "できる", "できた", "なる", "なった", "ある", "あった", "いる",
    "いた", "こと", "もの", "ため", "よう", "ところ", "など", "たち", "って", "という",
];

fn is_particle(s: &str) -> bool {
    PARTICLES.contains(&s)
}

fn is_punct_or_symbol_only(s: &str) -> bool {
    s.chars()
        .all(|c| matches!(c, '、' | '。' | '！' | '？' | '「' | '」' | '（' | '）' | '・' | ' ' | '　' | ',' | '.' | '!' | '?'))
}

/// Returns true if `engine.dict` has a real lexical candidate (not just KanaFallback) for `reading`.
pub fn has_real_dict_entry(engine: &SuzuriSkkEngine, reading: &str) -> bool {
    let cands = engine.dict.generate_candidates(reading, None, true, 4);
    cands
        .iter()
        .any(|c| c.source != CandidateSource::Fallback)
}

/// Segment a full hiragana reading into bunsetsu slices (in character ranges).
pub fn segment_reading(engine: &SuzuriSkkEngine, reading: &str) -> Vec<String> {
    let n = reading.chars().count();
    if n == 0 {
        return Vec::new();
    }
    if n <= 1 || is_punct_or_symbol_only(reading) {
        return vec![reading.to_string()];
    }

    // Fast path: if the entire reading is a direct lexical entry (e.g. `とる`, `しんき`,
    // `はつねみく`, `ぼっちざろっく`, `かわって`), keep it as a single segment!
    if has_real_dict_entry(engine, reading) {
        return vec![reading.to_string()];
    }

    // Build char-index -> byte-offset map
    let mut byte_off = Vec::with_capacity(n + 1);
    for (b, _) in reading.char_indices() {
        byte_off.push(b);
    }
    byte_off.push(reading.len());

    // DP: maximize total segmentation score
    let mut dp = vec![f32::NEG_INFINITY; n + 1];
    let mut back = vec![0usize; n + 1];
    dp[0] = 0.0;

    for i in 0..n {
        if !dp[i].is_finite() {
            continue;
        }
        let max_len = (n - i).min(16);
        for len in 1..=max_len {
            let j = i + len;
            let sub = &reading[byte_off[i]..byte_off[j]];

            let seg_score = if is_punct_or_symbol_only(sub) {
                if len == 1 {
                    2.0
                } else {
                    continue;
                }
            } else if is_particle(sub) {
                // Particles & common auxiliaries are clean segment boundaries
                1.5 + 2.0 * (len as f32)
            } else if len >= 2 {
                // Keep the original four-candidate existence check, while reusing the
                // eight candidates needed for frequency scoring.
                let top_cands = engine.dict.generate_candidates(sub, None, true, 8);
                if !top_cands
                    .iter()
                    .take(4)
                    .any(|c| c.source != CandidateSource::Fallback)
                {
                    continue;
                }
                // Scale both base and frequency score by `len` and subtract a strong
                // per-segment penalty (-3.0) so whole words (`しゃしん`) decisively beat
                // fragmented splits (`しゃ` + `しん`).
                let mut best_freq = 0.0f32;
                for c in &top_cands {
                    if c.source != CandidateSource::Fallback && c.freq_prior > best_freq {
                        best_freq = c.freq_prior;
                    }
                }
                (len as f32) * (2.5 + 1.8 * best_freq) - 3.0
            } else if len == 1 {
                // Fallback 1-char hiragana keep (low score so dict words & particles win)
                -2.5
            } else {
                continue;
            };

            let cand_score = dp[i] + seg_score;
            if cand_score > dp[j] {
                dp[j] = cand_score;
                back[j] = i;
            }
        }
    }

    // Reconstruct
    let mut segs = Vec::new();
    let mut cur = n;
    while cur > 0 {
        let prev = back[cur];
        let sub = &reading[byte_off[prev]..byte_off[cur]];
        segs.push(sub.to_string());
        cur = prev;
    }
    segs.reverse();

    // Merge consecutive raw 1-char non-particle fallback hiragana chunks (e.g. unknown kana words)
    let mut merged: Vec<String> = Vec::with_capacity(segs.len());
    for s in segs {
        let is_plain_fallback = s.chars().count() == 1
            && !is_particle(&s)
            && !is_punct_or_symbol_only(&s);
        if is_plain_fallback {
            if let Some(last) = merged.last_mut() {
                if !is_particle(last)
                    && !is_punct_or_symbol_only(last)
                    && !has_real_dict_entry(engine, last)
                {
                    last.push_str(&s);
                    continue;
                }
            }
        }
        merged.push(s);
    }

    merged
}

/// Convert one segment given `left_context`, keeping pure particles/punctuation as hiragana #1
/// while still providing kanji candidates below when available.
pub fn convert_segment(
    engine: &SuzuriSkkEngine,
    left_context: &str,
    reading: &str,
) -> Vec<RankedCandidate> {
    if is_punct_or_symbol_only(reading) {
        return vec![plain_candidate(reading)];
    }

    let req = ConvertRequest {
        left_context,
        global_context: &[],
        reading,
        okuri: None,
        allow_implicit_okuri: Some(true),
    };
    let mut ranked = engine.convert(&req);

    // For short standalone particles/auxiliaries (`を`, `は`, `が`, `に`, `です`, `ます`, etc.),
    // make sure the literal hiragana form is Rank #1 so `しゃしん | を | とる` stays `写真|を|撮る`!
    if is_particle(reading) {
        if let Some(pos) = ranked.iter().position(|r| r.candidate.surface == reading) {
            let item = ranked.remove(pos);
            ranked.insert(0, item);
        } else {
            ranked.insert(0, plain_candidate(reading));
        }
    }

    if ranked.is_empty() {
        ranked.push(plain_candidate(reading));
    }
    ranked
}

fn plain_candidate(surface: &str) -> RankedCandidate {
    RankedCandidate {
        candidate: suzuri_skk::Candidate {
            surface: surface.to_string(),
            stem: surface.to_string(),
            okuri: None,
            reading: surface.to_string(),
            annotation: None,
            dict_prior: 1.0,
            freq_prior: 0.0,
            is_explicit_okuri: false,
            source: CandidateSource::Fallback,
            kind: suzuri_skk::CandidateKind::KanaFallback,
        },
        total_score: 0.0,
        neural_score: 0.0,
        history: Default::default(),
    }
}
