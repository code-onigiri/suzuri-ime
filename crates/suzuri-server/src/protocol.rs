//! Zero-dependency, minimal JSON-line IPC protocol for `suzuri-server` <-> `fcitx5-suzuri`.

use suzuri_ime_core::{
    ImeResponse, InputMode, InputStyle, KeyEvent, PreeditStyle, PunctStyle, RomajiPreset,
    SelectKeys,
};

#[derive(Debug)]
pub enum Request {
    Ping,
    Key {
        sid: u64,
        event: KeyEvent,
    },
    Select {
        sid: u64,
        index: usize,
    },
    FocusIn {
        sid: u64,
        surrounding: Option<String>,
    },
    FocusOut {
        sid: u64,
    },
    Reset {
        sid: u64,
    },
    Close {
        sid: u64,
    },
    Config {
        sid: Option<u64>,
        style: Option<InputStyle>,
        sticky_shift: Option<Option<char>>,
        page_size: Option<usize>,
        show_annotations: Option<bool>,
        select_keys: Option<SelectKeys>,
        punct_style: Option<PunctStyle>,
        romaji_preset: Option<RomajiPreset>,
        dynamic_completion: Option<bool>,
        bilingual_shift: Option<bool>,
    },
    SetMode {
        sid: u64,
        mode: InputMode,
    },
    SetStyle {
        sid: u64,
        style: InputStyle,
    },
    ReloadDict,
}

pub fn parse_request(line: &str) -> Result<Request, String> {
    let op = extract_str(line, "op").ok_or_else(|| "missing op".to_string())?;
    let sid = extract_u64(line, "sid").unwrap_or(1);
    match op.as_str() {
        "ping" => Ok(Request::Ping),
        "key" => {
            let sym = extract_u64(line, "sym").unwrap_or(0) as u32;
            let unicode = extract_str(line, "unicode").and_then(|s| s.chars().next());
            let shift = extract_bool(line, "shift").unwrap_or(false);
            let ctrl = extract_bool(line, "ctrl").unwrap_or(false);
            let alt = extract_bool(line, "alt").unwrap_or(false);
            let super_key = extract_bool(line, "super").unwrap_or(false);
            let surrounding_left = extract_str(line, "surrounding").filter(|s| !s.is_empty());
            Ok(Request::Key {
                sid,
                event: KeyEvent {
                    sym,
                    unicode,
                    shift,
                    ctrl,
                    alt,
                    super_key,
                    surrounding_left,
                },
            })
        }
        "select" => {
            let index = extract_u64(line, "index").unwrap_or(0) as usize;
            Ok(Request::Select { sid, index })
        }
        "focus_in" => Ok(Request::FocusIn {
            sid,
            surrounding: extract_str(line, "surrounding").filter(|s| !s.is_empty()),
        }),
        "focus_out" => Ok(Request::FocusOut { sid }),
        "reset" => Ok(Request::Reset { sid }),
        "close" => Ok(Request::Close { sid }),
        "config" => {
            let style = extract_str(line, "style").and_then(|s| match s.as_str() {
                "skk_hybrid" | "skk" => Some(InputStyle::SkkHybrid),
                "standard" | "std" => Some(InputStyle::Standard),
                _ => None,
            });
            let sticky_shift = extract_str(line, "sticky_shift").map(|s| s.chars().next());
            let page_size = extract_u64(line, "page_size").map(|v| v as usize);
            let show_annotations = extract_bool(line, "show_annotations");
            let select_keys = extract_str(line, "select_keys").and_then(|s| match s.as_str() {
                "home_row" | "homerow" | "asdfjkl" => Some(SelectKeys::HomeRow),
                "digits" | "numbers" => Some(SelectKeys::Digits),
                _ => None,
            });
            let punct_style = extract_str(line, "punct_style").and_then(|s| match s.as_str() {
                "jp" => Some(PunctStyle::Jp),
                "wide_comma_period" => Some(PunctStyle::WideCommaPeriod),
                "jp_comma_wide_period" => Some(PunctStyle::JpCommaWidePeriod),
                "wide_comma_jp_period" => Some(PunctStyle::WideCommaJpPeriod),
                _ => None,
            });
            let romaji_preset =
                extract_str(line, "romaji_preset").and_then(|s| match s.as_str() {
                    "azik" => Some(RomajiPreset::Azik),
                    "standard" => Some(RomajiPreset::Standard),
                    _ => None,
                });
            let dynamic_completion = extract_bool(line, "dynamic_completion");
            let bilingual_shift = extract_bool(line, "bilingual_shift");
            let sid_opt = extract_u64(line, "sid");
            Ok(Request::Config {
                sid: sid_opt,
                style,
                sticky_shift,
                page_size,
                show_annotations,
                select_keys,
                punct_style,
                romaji_preset,
                dynamic_completion,
                bilingual_shift,
            })
        }
        "set_mode" => {
            let mode = match extract_str(line, "mode").as_deref() {
                Some("katakana") => InputMode::Katakana,
                Some("latin") | Some("ascii") => InputMode::Latin,
                Some("fullwidth_latin") | Some("wide_latin") => InputMode::FullwidthLatin,
                _ => InputMode::Hiragana,
            };
            Ok(Request::SetMode { sid, mode })
        }
        "set_style" => {
            let style = match extract_str(line, "style").as_deref() {
                Some("standard") | Some("std") => InputStyle::Standard,
                _ => InputStyle::SkkHybrid,
            };
            Ok(Request::SetStyle { sid, style })
        }
        "reload_dict" => Ok(Request::ReloadDict),
        other => Err(format!("unknown op: {other}")),
    }
}

pub fn encode_response(resp: &ImeResponse, latency_us: u64) -> String {
    let mut out = String::with_capacity(256);
    out.push_str("{\"ok\":true,\"handled\":");
    out.push_str(if resp.handled { "true" } else { "false" });
    out.push_str(",\"commit\":\"");
    push_escaped(&mut out, &resp.commit);
    out.push_str("\",\"delete_surrounding_chars\":");
    out.push_str(&resp.delete_surrounding_chars.to_string());
    out.push_str(",\"cursor_pos\":");
    out.push_str(&resp.cursor_pos.to_string());
    out.push_str(",\"preedit\":[");
    for (i, sp) in resp.preedit.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"text\":\"");
        push_escaped(&mut out, &sp.text);
        out.push_str("\",\"style\":\"");
        out.push_str(match sp.style {
            PreeditStyle::Normal => "normal",
            PreeditStyle::Underline => "underline",
            PreeditStyle::Highlight => "highlight",
        });
        out.push_str("\"}");
    }
    out.push_str("],\"candidates\":[");
    for (i, c) in resp.candidates.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"surface\":\"");
        push_escaped(&mut out, &c.surface);
        out.push_str("\",\"annotation\":\"");
        push_escaped(&mut out, &c.annotation);
        out.push_str("\",\"label\":\"");
        push_escaped(&mut out, &c.label);
        out.push_str("\"}");
    }
    out.push_str("],\"cand_cursor\":");
    out.push_str(&resp.cand_cursor.to_string());
    out.push_str(",\"total_candidates\":");
    out.push_str(&resp.total_candidates.to_string());
    out.push_str(",\"mode_label\":\"");
    push_escaped(&mut out, &resp.mode_label);
    out.push_str("\",\"aux_up\":\"");
    push_escaped(&mut out, &resp.aux_up);
    out.push_str("\",\"latency_us\":");
    out.push_str(&latency_us.to_string());
    out.push('}');
    out
}

pub fn encode_error(msg: &str) -> String {
    let mut out = String::from("{\"ok\":false,\"error\":\"");
    push_escaped(&mut out, msg);
    out.push_str("\"}");
    out
}

pub fn push_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
}

fn find_key_value_start<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{key}\"");
    let mut idx = 0usize;
    let bytes = json.as_bytes();
    while let Some(pos) = json[idx..].find(&pat) {
        let abs = idx + pos;
        let after = abs + pat.len();
        let prev = json[..abs].trim_end();
        let valid_key_pos = prev.ends_with('{') || prev.ends_with(',');
        if valid_key_pos && after < bytes.len() {
            let rest = json[after..].trim_start();
            if let Some(val) = rest.strip_prefix(':') {
                return Some(val.trim_start());
            }
        }
        idx = after;
    }
    None
}

fn extract_str(json: &str, key: &str) -> Option<String> {
    let val = find_key_value_start(json, key)?;
    if !val.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = val[1..].chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => {
                let esc = chars.next()?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let hex: String = chars.by_ref().take(4).collect();
                        if let Ok(code) = u32::from_str_radix(&hex, 16) {
                            if let Some(c) = char::from_u32(code) {
                                out.push(c);
                            }
                        }
                    }
                    other => out.push(other),
                }
            }
            other => out.push(other),
        }
    }
    None
}

fn extract_u64(json: &str, key: &str) -> Option<u64> {
    let val = find_key_value_start(json, key)?;
    let digits: String = val.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

fn extract_bool(json: &str, key: &str) -> Option<bool> {
    let val = find_key_value_start(json, key)?;
    if val.starts_with("true") {
        Some(true)
    } else if val.starts_with("false") {
        Some(false)
    } else {
        None
    }
}
