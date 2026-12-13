//! Dynamic conversion candidates:
//! - Calendar date/time expansion (`きょう`, `きのう`, `あした`, `ことし`, `いま`, `にちじ`)
//! - SKK numeric conversion (`2026ねん` -> `2026年` / `２０２６年` / `二〇二六年`,
//!   `300えん` -> `300円` / `三百円` / `３００円`, etc.)

use std::time::{SystemTime, UNIX_EPOCH};

use suzuri_skk::{
    Candidate, CandidateKind, CandidateSource, ConvertRequest, RankedCandidate, SuzuriSkkEngine,
};

use crate::romaji::ascii_to_fullwidth;

fn make_dynamic_cand(reading: &str, surface: String, annotation: &str, score: f32) -> RankedCandidate {
    RankedCandidate {
        candidate: Candidate {
            surface: surface.clone(),
            stem: surface,
            okuri: None,
            reading: reading.to_string(),
            annotation: Some(annotation.to_string()),
            dict_prior: 0.9,
            freq_prior: 0.5,
            is_explicit_okuri: false,
            source: CandidateSource::DomainDict,
            kind: CandidateKind::Word,
        },
        total_score: score,
        neural_score: score,
        history: Default::default(),
    }
}

/// Pure-Rust civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d)
}

/// Day of week for JST days since 1970-01-01 (1970-01-01 was Thursday = 4).
fn weekday_jp(days_since_epoch: i64) -> &'static str {
    let idx = ((days_since_epoch + 4).rem_euclid(7)) as usize;
    ["日", "月", "火", "水", "木", "金", "土"][idx]
}

fn current_jst_ymd_hms() -> (i64, u32, u32, u32, u32, i64) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // Japan Standard Time (UTC+9)
    let jst = secs + 9 * 3600;
    let days = jst.div_euclid(86400);
    let rem = jst.rem_euclid(86400);
    let hour = (rem / 3600) as u32;
    let min = ((rem % 3600) / 60) as u32;
    let (y, m, d) = civil_from_days(days);
    (y, m, d, hour, min, days)
}

/// Generate dynamic calendar date/time candidates for readings like `きょう`, `あした`, `いま`.
pub fn dynamic_date_candidates(reading: &str) -> Vec<RankedCandidate> {
    let (y, m, d, hh, mm, days) = current_jst_ymd_hms();
    let format_day = |offset: i64, tag: &str| -> Vec<RankedCandidate> {
        let target_days = days + offset;
        let (yy, mm2, dd2) = civil_from_days(target_days);
        let wd = weekday_jp(target_days);
        vec![
            make_dynamic_cand(
                reading,
                format!("{yy}年{mm2}月{dd2}日"),
                tag,
                -0.2,
            ),
            make_dynamic_cand(
                reading,
                format!("{yy}-{mm2:02}-{dd2:02}"),
                tag,
                -0.3,
            ),
            make_dynamic_cand(
                reading,
                format!("{yy}/{mm2:02}/{dd2:02}({wd})"),
                tag,
                -0.4,
            ),
        ]
    };

    match reading {
        "きょう" | "ほんじつ" => format_day(0, "[今日]"),
        "きのう" | "さくじつ" => format_day(-1, "[昨日]"),
        "あした" | "あす" | "みょうにち" => format_day(1, "[明日]"),
        "ことし" | "ほんねん" => vec![
            make_dynamic_cand(reading, format!("{y}年"), "[今年]", -0.2),
            make_dynamic_cand(reading, format!("{y}"), "[今年]", -0.3),
        ],
        "こんげつ" => vec![make_dynamic_cand(
            reading,
            format!("{y}年{m}月"),
            "[今月]",
            -0.2,
        )],
        "いま" | "じこく" => vec![
            make_dynamic_cand(reading, format!("{hh:02}:{mm:02}"), "[現在時刻]", -0.2),
            make_dynamic_cand(reading, format!("{hh}時{mm}分"), "[現在時刻]", -0.3),
        ],
        "にちじ" | "ひづけ" => {
            let wd = weekday_jp(days);
            vec![
                make_dynamic_cand(reading, format!("{y}年{m}月{d}日({wd})"), "[日付]", 4.0),
                make_dynamic_cand(reading, format!("{y}-{m:02}-{d:02}"), "[ISO日付]", 3.8),
                make_dynamic_cand(
                    reading,
                    format!("{y}-{m:02}-{d:02} {hh:02}:{mm:02}"),
                    "[日時]",
                    3.6,
                ),
            ]
        }
        _ => Vec::new(),
    }
}

/// Convert digits to positional kanji (`2026` -> `二〇二六`).
fn digits_to_positional_kanji(digits: &str) -> String {
    digits
        .chars()
        .map(|c| match c {
            '0' => '〇',
            '1' => '一',
            '2' => '二',
            '3' => '三',
            '4' => '四',
            '5' => '五',
            '6' => '六',
            '7' => '七',
            '8' => '八',
            '9' => '九',
            o => o,
        })
        .collect()
}

/// Convert integer (up to 9999_9999_9999) to natural Japanese kanji numerals (`300` -> `三百`).
fn u64_to_kanji_numeral(mut n: u64) -> String {
    if n == 0 {
        return "〇".to_string();
    }
    const DIG: [&str; 10] = ["", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    const SMALL: [&str; 4] = ["", "十", "百", "千"];
    const BIG: [&str; 4] = ["", "万", "億", "兆"];

    let mut groups = Vec::new();
    let mut g = 0;
    while n > 0 && g < 4 {
        let chunk = (n % 10000) as usize;
        if chunk > 0 {
            let mut s = String::new();
            let d = [chunk % 10, (chunk / 10) % 10, (chunk / 100) % 10, chunk / 1000];
            for pos in (0..4).rev() {
                if d[pos] == 0 {
                    continue;
                }
                if !(pos > 0 && d[pos] == 1) {
                    s.push_str(DIG[d[pos]]);
                }
                s.push_str(SMALL[pos]);
            }
            s.push_str(BIG[g]);
            groups.push(s);
        }
        n /= 10000;
        g += 1;
    }
    groups.reverse();
    groups.concat()
}

/// SKK numeric conversion for readings starting with ASCII digits (e.g. `2026ねん`, `300えん`, `5にん`).
pub fn dynamic_numeric_candidates(
    engine: &SuzuriSkkEngine,
    left_context: &str,
    reading: &str,
) -> Vec<RankedCandidate> {
    let digit_end = reading
        .char_indices()
        .find(|&(_, c)| !c.is_ascii_digit())
        .map(|(i, _)| i)
        .unwrap_or(reading.len());
    if digit_end == 0 {
        return Vec::new();
    }
    let num_str = &reading[..digit_end];
    let suffix = &reading[digit_end..];
    if num_str.len() > 12 {
        return Vec::new();
    }

    let fw_num = ascii_to_fullwidth(num_str);
    let pos_kanji = digits_to_positional_kanji(num_str);
    let nat_kanji = num_str.parse::<u64>().ok().map(u64_to_kanji_numeral);

    if suffix.is_empty() {
        let mut out = vec![
            make_dynamic_cand(reading, num_str.to_string(), "[半角数字]", 4.0),
            make_dynamic_cand(reading, fw_num, "[全角数字]", 3.5),
            make_dynamic_cand(reading, pos_kanji.clone(), "[漢数字]", 3.0),
        ];
        if let Some(nk) = nat_kanji {
            if nk != pos_kanji {
                out.push(make_dynamic_cand(reading, nk, "[漢数字]", 3.2));
            }
        }
        return out;
    }

    // Look up SKK `#<suffix>` pattern first (e.g. `#ねん`, `#えん`, `#がつ`, `#にち`),
    // then fall back to counter lookup for `<suffix>`!
    let mut counters: Vec<String> = Vec::new();
    let hash_key = format!("#{suffix}");
    let hash_cands = engine.dict.generate_candidates(&hash_key, None, false, 6);
    for c in hash_cands {
        if c.source != suzuri_skk::CandidateSource::Fallback {
            if let Some(rest) = c.surface.strip_prefix("#0")
                .or_else(|| c.surface.strip_prefix("#1"))
                .or_else(|| c.surface.strip_prefix("#2"))
                .or_else(|| c.surface.strip_prefix("#3"))
                .or_else(|| c.surface.strip_prefix('#'))
            {
                if !rest.is_empty() && !counters.iter().any(|x| x == rest) {
                    counters.push(rest.to_string());
                }
            }
        }
    }

    // Common built-in counters for instant clean results
    let builtin_counter: Option<&str> = match suffix {
        "ねん" => Some("年"),
        "がつ" => Some("月"),
        "かげつ" => Some("ヶ月"),
        "にち" => Some("日"),
        "じ" => Some("時"),
        "ふん" | "ぷん" => Some("分"),
        "びょう" => Some("秒"),
        "えん" => Some("円"),
        "まん" => Some("万"),
        "おく" => Some("億"),
        "にん" => Some("人"),
        "かい" => Some("回"),
        "ばん" => Some("番"),
        "まい" => Some("枚"),
        "ほん" | "ぽん" | "ぼん" => Some("本"),
        "こ" => Some("個"),
        "だい" => Some("台"),
        "けん" => Some("件"),
        "さい" => Some("歳"),
        "わり" => Some("割"),
        "ばい" => Some("倍"),
        "じゅう" => Some("重"),
        "ど" => Some("度"),
        "め" => Some("目"),
        _ => None,
    };
    if let Some(bc) = builtin_counter {
        if !counters.iter().any(|x| x == bc) {
            counters.insert(0, bc.to_string());
        }
    }

    // Also try converting the suffix with `engine` if still empty
    if counters.is_empty() {
        let req = ConvertRequest {
            left_context,
            global_context: &[],
            reading: suffix,
            okuri: None,
            allow_implicit_okuri: Some(true),
        };
        for r in engine.convert(&req).into_iter().take(3) {
            if r.candidate.source != suzuri_skk::CandidateSource::Fallback {
                if !counters.iter().any(|x| x == &r.candidate.surface) {
                    counters.push(r.candidate.surface);
                }
            }
        }
    }

    let mut out = Vec::new();
    for (ci, ctr) in counters.iter().take(3).enumerate() {
        let base = 4.5 - 0.5 * (ci as f32);
        out.push(make_dynamic_cand(
            reading,
            format!("{num_str}{ctr}"),
            "[数値変換]",
            base,
        ));
        if ci == 0 {
            if let Some(ref nk) = nat_kanji {
                out.push(make_dynamic_cand(
                    reading,
                    format!("{nk}{ctr}"),
                    "[漢数字]",
                    base - 0.3,
                ));
            }
            if nat_kanji.as_deref() != Some(pos_kanji.as_str()) {
                out.push(make_dynamic_cand(
                    reading,
                    format!("{pos_kanji}{ctr}"),
                    "[漢数字]",
                    base - 0.4,
                ));
            }
            out.push(make_dynamic_cand(
                reading,
                format!("{fw_num}{ctr}"),
                "[全角数字]",
                base - 0.6,
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kanji_numerals_and_dates_work() {
        assert_eq!(u64_to_kanji_numeral(300), "三百");
        assert_eq!(u64_to_kanji_numeral(2026), "二千二十六");
        assert_eq!(digits_to_positional_kanji("2026"), "二〇二六");
        let dates = dynamic_date_candidates("きょう");
        assert!(dates.len() >= 3);
        assert!(dates[0].candidate.surface.contains('年'));
    }
}
