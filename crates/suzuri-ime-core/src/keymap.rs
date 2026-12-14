//! Fully customizable keybinding map (`~/.config/suzuri-ime/keymap.tsv`) for `suzuri-ime`.
//!
//! Format (one action per line):
//!   action_name<TAB>Key1,Key2,...
//! Examples:
//!   toggle_style	Ctrl+Shift+M
//!   prev_candidate	Up,Shift+Tab,x
//!   undo_commit	Ctrl+Backspace,Ctrl+/

use std::fs;
use std::path::{Path, PathBuf};

use crate::state::{KeyEvent, keysym};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    ToggleStyle,
    ToHiraganaMode,
    ToggleKatakana,
    ModeLatin,
    ModeFullwidthLatin,
    StartAbbrev,
    StickyShift,
    Convert,
    NextCandidate,
    PrevCandidate,
    NextPage,
    PrevPage,
    Commit,
    Cancel,
    UndoCommit,
    RetroConvert,
    JaToEnConvert,
    EmojiConvert,
    RegisterWord,
    PurgeWord,
    DynamicComplete,
    ShrinkSegment,
    GrowSegment,
    PrevSegment,
    NextSegment,
    FnHiragana,
    FnKatakana,
    FnHalfwidthKata,
    FnFullwidthAscii,
    FnHalfwidthAscii,
}

pub const ALL_ACTIONS: &[Action] = &[
    Action::ToggleStyle,
    Action::ToHiraganaMode,
    Action::ToggleKatakana,
    Action::ModeLatin,
    Action::ModeFullwidthLatin,
    Action::StartAbbrev,
    Action::StickyShift,
    Action::Convert,
    Action::NextCandidate,
    Action::PrevCandidate,
    Action::NextPage,
    Action::PrevPage,
    Action::Commit,
    Action::Cancel,
    Action::UndoCommit,
    Action::RetroConvert,
    Action::JaToEnConvert,
    Action::EmojiConvert,
    Action::RegisterWord,
    Action::PurgeWord,
    Action::DynamicComplete,
    Action::ShrinkSegment,
    Action::GrowSegment,
    Action::PrevSegment,
    Action::NextSegment,
    Action::FnHiragana,
    Action::FnKatakana,
    Action::FnHalfwidthKata,
    Action::FnFullwidthAscii,
    Action::FnHalfwidthAscii,
];

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Action::ToggleStyle => "toggle_style",
            Action::ToHiraganaMode => "to_hiragana_mode",
            Action::ToggleKatakana => "toggle_katakana",
            Action::ModeLatin => "mode_latin",
            Action::ModeFullwidthLatin => "mode_fullwidth_latin",
            Action::StartAbbrev => "start_abbrev",
            Action::StickyShift => "sticky_shift",
            Action::Convert => "convert",
            Action::NextCandidate => "next_candidate",
            Action::PrevCandidate => "prev_candidate",
            Action::NextPage => "next_page",
            Action::PrevPage => "prev_page",
            Action::Commit => "commit",
            Action::Cancel => "cancel",
            Action::UndoCommit => "undo_commit",
            Action::RetroConvert => "retro_convert",
            Action::JaToEnConvert => "ja_to_en_convert",
            Action::EmojiConvert => "emoji_convert",
            Action::RegisterWord => "register_word",
            Action::PurgeWord => "purge_word",
            Action::DynamicComplete => "dynamic_complete",
            Action::ShrinkSegment => "shrink_segment",
            Action::GrowSegment => "grow_segment",
            Action::PrevSegment => "prev_segment",
            Action::NextSegment => "next_segment",
            Action::FnHiragana => "fn_hiragana",
            Action::FnKatakana => "fn_katakana",
            Action::FnHalfwidthKata => "fn_halfwidth_kata",
            Action::FnFullwidthAscii => "fn_fullwidth_ascii",
            Action::FnHalfwidthAscii => "fn_halfwidth_ascii",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        let norm: String = s
            .chars()
            .filter(|c| *c != '_' && *c != '-' && !c.is_whitespace())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        ALL_ACTIONS.iter().copied().find(|a| {
            let anorm: String = a.as_str().chars().filter(|c| *c != '_').collect();
            anorm == norm
        })
    }

    fn idx(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyChord {
    pub sym: Option<u32>,
    pub unicode: Option<char>,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl KeyChord {
    pub fn parse(spec: &str) -> Option<Self> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;

        // Split modifier prefixes `Ctrl+Shift+M` while preserving literal `+` as key name
        let mut rest = trimmed;
        loop {
            if let Some(r) = strip_prefix_ci(rest, "ctrl+") {
                ctrl = true;
                rest = r;
            } else if let Some(r) = strip_prefix_ci(rest, "control+") {
                ctrl = true;
                rest = r;
            } else if let Some(r) = strip_prefix_ci(rest, "shift+") {
                shift = true;
                rest = r;
            } else if let Some(r) = strip_prefix_ci(rest, "alt+") {
                alt = true;
                rest = r;
            } else {
                break;
            }
        }

        let key_lc = rest.to_ascii_lowercase();
        let sym = match key_lc.as_str() {
            "space" => Some(keysym::SPACE),
            "return" | "enter" => Some(keysym::RETURN),
            "escape" | "esc" => Some(keysym::ESCAPE),
            "backspace" | "bs" => Some(keysym::BACKSPACE),
            "delete" | "del" => Some(keysym::DELETE),
            "tab" => Some(if shift {
                keysym::ISO_LEFT_TAB
            } else {
                keysym::TAB
            }),
            "iso_left_tab" => {
                shift = true;
                Some(keysym::ISO_LEFT_TAB)
            }
            "left" => Some(keysym::LEFT),
            "right" => Some(keysym::RIGHT),
            "up" => Some(keysym::UP),
            "down" => Some(keysym::DOWN),
            "home" => Some(keysym::HOME),
            "end" => Some(keysym::END),
            "page_up" | "pageup" | "pgup" => Some(keysym::PAGE_UP),
            "page_down" | "pagedown" | "pgdn" => Some(keysym::PAGE_DOWN),
            "f6" => Some(keysym::F6),
            "f7" => Some(keysym::F7),
            "f8" => Some(keysym::F8),
            "f9" => Some(keysym::F9),
            "f10" => Some(keysym::F10),
            "henkan" => Some(keysym::HENKAN),
            "muhenkan" => Some(keysym::MUHENKAN),
            "hiragana_katakana" => Some(keysym::HIRAGANA_KATAKANA),
            "eisu_toggle" | "eisu" => Some(keysym::EISU_TOGGLE),
            "comma" => return Some(Self { sym: Some(',' as u32), unicode: Some(','), ctrl, shift, alt }),
            _ => None,
        };

        if let Some(s) = sym {
            return Some(Self {
                sym: Some(s),
                unicode: None,
                ctrl,
                shift,
                alt,
            });
        }

        // Single printable char
        let mut chars = rest.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            let is_upper = ch.is_ascii_uppercase();
            if is_upper {
                shift = true;
            }
            return Some(Self {
                sym: Some(ch as u32),
                unicode: Some(ch),
                ctrl,
                shift,
                alt,
            });
        }
        None
    }

    pub fn matches(&self, ev: &KeyEvent) -> bool {
        if self.ctrl != ev.ctrl || self.alt != ev.alt {
            return false;
        }
        // Special keysym match
        if let Some(s) = self.sym {
            // Handle Shift+Tab matching either ISO_LEFT_TAB or Shift+TAB
            if s == keysym::ISO_LEFT_TAB && (ev.sym == keysym::ISO_LEFT_TAB || (ev.sym == keysym::TAB && ev.shift)) {
                return true;
            }
            if self.unicode.is_none() {
                return ev.sym == s && self.shift == ev.shift;
            }
        }
        // Printable char match
        if let Some(ch) = self.unicode {
            if self.ctrl {
                // For Ctrl+letter / Ctrl+Shift+letter, match case-insensitively on letter + exact shift
                if let Some(ech) = ev.unicode {
                    if ech.to_ascii_lowercase() == ch.to_ascii_lowercase() && self.shift == ev.shift {
                        return true;
                    }
                }
                let lower_sym = ch.to_ascii_lowercase() as u32;
                let upper_sym = ch.to_ascii_uppercase() as u32;
                if (ev.sym == lower_sym || ev.sym == upper_sym) && self.shift == ev.shift {
                    return true;
                }
                return false;
            }
            // Non-Ctrl printable char: match exact unicode (e.g. 'x' vs 'X', ';' vs ':', 'l' vs 'L')
            if ev.unicode == Some(ch) {
                return true;
            }
        }
        false
    }
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct KeyMap {
    bindings: Vec<Vec<KeyChord>>,
}

impl Default for KeyMap {
    fn default() -> Self {
        let mut km = Self {
            bindings: vec![Vec::new(); ALL_ACTIONS.len()],
        };
        km.set_str(Action::ToggleStyle, "");
        km.set_str(Action::ToHiraganaMode, "Ctrl+j,Henkan,Hiragana_Katakana");
        km.set_str(Action::ToggleKatakana, "q");
        // Disabled `l` / `L` by default so Shift+L (`Linux`/`LINE`/`LLM`) and `la`/`ltu` work cleanly
        // in Meltype bilingual Shift mode; enable via `enable_latin_mode_switch` + keymap if desired.
        km.set_str(Action::ModeLatin, "Eisu_toggle");
        km.set_str(Action::ModeFullwidthLatin, "");
        km.set_str(Action::StartAbbrev, "/");
        km.set_str(Action::StickyShift, ";");
        km.set_str(Action::Convert, "Space,Henkan");
        km.set_str(Action::NextCandidate, "Space,Down,Tab,Henkan");
        km.set_str(Action::PrevCandidate, "Up,Shift+Tab,x");
        km.set_str(Action::NextPage, "Page_Down");
        km.set_str(Action::PrevPage, "Page_Up");
        km.set_str(Action::Commit, "Return,Ctrl+j");
        km.set_str(Action::Cancel, "Escape,Ctrl+g");
        km.set_str(Action::UndoCommit, "Ctrl+Backspace,Ctrl+/");
        km.set_str(Action::RetroConvert, "Ctrl+Shift+Space");
        km.set_str(Action::JaToEnConvert, "Ctrl+e");
        km.set_str(Action::EmojiConvert, "Ctrl+Shift+E");
        km.set_str(Action::RegisterWord, "Ctrl+r");
        km.set_str(Action::PurgeWord, "X");
        km.set_str(Action::DynamicComplete, "Tab");
        km.set_str(Action::ShrinkSegment, "Shift+Left");
        km.set_str(Action::GrowSegment, "Shift+Right");
        km.set_str(Action::PrevSegment, "Left");
        km.set_str(Action::NextSegment, "Right");
        km.set_str(Action::FnHiragana, "F6");
        km.set_str(Action::FnKatakana, "F7");
        km.set_str(Action::FnHalfwidthKata, "F8");
        km.set_str(Action::FnFullwidthAscii, "F9");
        km.set_str(Action::FnHalfwidthAscii, "F10");
        km
    }
}

impl KeyMap {
    pub fn set_str(&mut self, action: Action, spec_list: &str) {
        let mut parsed = Vec::new();
        for tok in spec_list.split(',') {
            if let Some(c) = KeyChord::parse(tok) {
                parsed.push(c);
            }
        }
        self.bindings[action.idx()] = parsed;
    }

    pub fn matches(&self, action: Action, ev: &KeyEvent) -> bool {
        self.bindings[action.idx()].iter().any(|c| c.matches(ev))
    }

    pub fn load_tsv(&mut self, path: &Path) -> usize {
        let Ok(text) = fs::read_to_string(path) else {
            return 0;
        };
        self.load_tsv_str(&text)
    }

    pub fn load_tsv_str(&mut self, text: &str) -> usize {
        let mut count = 0;
        for raw_line in text.lines() {
            // Preserve trailing `\t` so `action_name\t` (empty right-hand side) clears the binding!
            let line = raw_line.trim_end_matches(&['\r', '\n'][..]);
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('\t') {
                if let Some(act) = Action::from_str(k.trim()) {
                    let val = v.trim();
                    if val.is_empty() || val == "-" || val.eq_ignore_ascii_case("none") {
                        self.set_str(act, "");
                    } else {
                        self.set_str(act, val);
                    }
                    count += 1;
                }
            }
        }
        count
    }
}

pub fn default_keymap_path() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("suzuri-ime").join("keymap.tsv");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".config/suzuri-ime/keymap.tsv");
        }
    }
    PathBuf::from("keymap.tsv")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_keymap_and_custom_override_work() {
        let mut km = KeyMap::default();
        let retro = KeyEvent {
            sym: keysym::SPACE,
            unicode: Some(' '),
            shift: true,
            ctrl: true,
            alt: false,
            super_key: false,
            surrounding_left: None,
        };
        assert!(km.matches(Action::RetroConvert, &retro));
        km.load_tsv_str("toggle_style\tCtrl+Shift+M\n");
        let mut toggle = KeyEvent::ctrl_char('M');
        toggle.shift = true;
        assert!(km.matches(Action::ToggleStyle, &toggle));
        assert!(km.matches(Action::PrevCandidate, &KeyEvent::char_key('x')));
        assert!(!km.matches(Action::PrevCandidate, &KeyEvent::char_key('X')));
        assert!(km.matches(Action::PurgeWord, &KeyEvent::char_key('X')));

        // Override PrevCandidate to `Ctrl+p`
        km.set_str(Action::PrevCandidate, "Ctrl+p,Up");
        assert!(km.matches(Action::PrevCandidate, &KeyEvent::ctrl_char('p')));
        assert!(!km.matches(Action::PrevCandidate, &KeyEvent::char_key('x')));

        // Empty binding in TSV (`action\t\n`) MUST clear/disable the action!
        km.set_str(Action::ModeLatin, "l,Eisu_toggle");
        assert!(km.matches(Action::ModeLatin, &KeyEvent::char_key('l')));
        km.load_tsv_str("mode_latin\t\nmode_fullwidth_latin\t-\n");
        assert!(!km.matches(Action::ModeLatin, &KeyEvent::char_key('l')));
        assert!(!km.matches(Action::ModeLatin, &KeyEvent::special(keysym::EISU_TOGGLE)));
        assert!(!km.matches(Action::ModeFullwidthLatin, &KeyEvent::char_key('L')));
    }
}
