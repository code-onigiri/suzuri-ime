//! Dual-mode IME state machine (`SkkHybrid` + `Standard`) with:
//! - #1 Raw romaji retention (`F6` ひらがな / `F7` カタカナ / `F8` 半角カナ / `F9` 全角英数 / `F10` 半角英数)
//! - #2 `z`-prefix symbols, configurable punctuation style, fullwidth Latin mode (`L`)
//! - #3 Mid-string cursor movement & editing in `Composing` (`Left`/`Right`/`Home`/`End`/`Delete`)
//! - #4 Commit undo / re-conversion (`Ctrl+Backspace` / `Ctrl+/`) that reverts that commit's learning
//! - #5 Real-time re-ranking of trailing segments when earlier segment changes (`Standard` mode)
//! - #6 Opt-in dynamic prefix completion (`Tab` completion in `Composing`)
//! - #7 True recursive user-dictionary registration (`▼読み【...】`) & `X` user-dict purge
//! - #8 Configurable candidate selection keys (`Digits` `1..9` vs `HomeRow` `a s d f j k l`)
//! - #10 Dynamic date/time & SKK `#` numeric conversion
//! - #12 Opt-in AZIK & custom romaji table (`RomajiRules`)
//! - Meltype-style seamless English/Japanese conversion in Shift (`▽`) mode!

use suzuri_skk::{CandidateSource, CommitRecord, ConvertRequest, RankedCandidate, SuzuriSkkEngine};

use crate::bilingual::{
    BilingualCasePolicy, build_bilingual_english_candidates, english_prefix_completions,
    generate_bilingual_english_candidates, is_romaji_broken,
};
use crate::dynamic::{dynamic_date_candidates, dynamic_numeric_candidates};
use crate::keymap::{Action, KeyMap};
use crate::romaji::{
    PunctStyle, RomajiBuffer, RomajiPreset, RomajiRules, ascii_to_fullwidth, hira_to_halfwidth_kata,
    hira_to_kata,
};
use crate::segment::{convert_segment, has_real_dict_entry, segment_reading};
use crate::user_dict::UserDictStore;

/// Standard X11 / Fcitx5 keysym constants used by `KeyEvent::sym`.
pub mod keysym {
    pub const BACKSPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const RETURN: u32 = 0xff0d;
    pub const ESCAPE: u32 = 0xff1b;
    pub const DELETE: u32 = 0xffff;
    pub const HOME: u32 = 0xff50;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const END: u32 = 0xff57;
    pub const ISO_LEFT_TAB: u32 = 0xfe20;
    pub const SPACE: u32 = 0x0020;
    pub const F6: u32 = 0xffc3;
    pub const F7: u32 = 0xffc4;
    pub const F8: u32 = 0xffc5;
    pub const F9: u32 = 0xffc6;
    pub const F10: u32 = 0xffc7;
    pub const HENKAN: u32 = 0xff23;
    pub const MUHENKAN: u32 = 0xff22;
    pub const HIRAGANA_KATAKANA: u32 = 0xff27;
    pub const EISU_TOGGLE: u32 = 0xff30;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputStyle {
    SkkHybrid,
    Standard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Hiragana,
    Katakana,
    Latin,
    FullwidthLatin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SelectKeys {
    #[default]
    Digits,
    HomeRow,
}

/// Behavior when pressing `Shift + letter` in `SkkHybrid` Idle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShiftAction {
    /// Start `▽` conversion (SKK standard + Meltype bilingual).
    #[default]
    StartConversion,
    /// Commit uppercase ASCII letter directly (use StickyShift `;` to start `▽`).
    DirectAscii,
    /// Switch into Latin (`A`) mode and pass the uppercase letter through.
    ToggleLatin,
}

const HOME_ROW_KEYS: [char; 7] = ['a', 's', 'd', 'f', 'j', 'k', 'l'];

#[derive(Debug, Clone)]
pub struct ImeConfig {
    pub style: InputStyle,
    pub initial_mode: InputMode,
    pub shift_action: ShiftAction,
    pub sticky_shift: Option<char>,
    pub allow_implicit_okuri: bool,
    pub allow_explicit_okuri: bool,
    pub skk_auto_commit: bool,
    pub enter_sends_newline: bool,
    pub space_cycles_to_register: bool,
    pub show_skk_markers: bool,
    pub page_size: usize,
    pub show_annotations: bool,
    pub select_keys: SelectKeys,
    /// Optional custom candidate selection key sequence (e.g. "asdfghjkl", "12345qwert").
    /// When non-empty, overrides `select_keys`.
    pub custom_select_chars: String,
    pub punct_style: PunctStyle,
    pub enable_z_symbols: bool,
    pub romaji_preset: RomajiPreset,
    pub enable_dynamic_completion: bool,
    pub enable_bilingual_shift: bool,
    pub bilingual_case_policy: BilingualCasePolicy,
    pub include_fallback_english: bool,
    pub enable_dynamic_date: bool,
    pub enable_dynamic_numeric: bool,
    pub enable_emoji_candidates: bool,
    pub enable_history_learning: bool,
    pub reset_mode_on_focus_in: bool,
    /// Enable halfwidth (`A`) / fullwidth (`Ａ`) Latin mode switch keys (`mode_latin` / `mode_fullwidth_latin`).
    /// Default `false` so Shift+L (`Linux`/`LINE`/`LLM`) and `la`/`ltu` work smoothly in bilingual mode!
    pub enable_latin_mode_switch: bool,
}

impl Default for ImeConfig {
    fn default() -> Self {
        Self {
            style: InputStyle::SkkHybrid,
            initial_mode: InputMode::Hiragana,
            shift_action: ShiftAction::StartConversion,
            sticky_shift: Some(';'),
            allow_implicit_okuri: true,
            allow_explicit_okuri: true,
            skk_auto_commit: true,
            enter_sends_newline: false,
            space_cycles_to_register: true,
            show_skk_markers: true,
            page_size: 9,
            show_annotations: true,
            select_keys: SelectKeys::Digits,
            custom_select_chars: String::new(),
            punct_style: PunctStyle::Jp,
            enable_z_symbols: true,
            romaji_preset: RomajiPreset::Standard,
            enable_dynamic_completion: false,
            enable_bilingual_shift: true,
            bilingual_case_policy: BilingualCasePolicy::PreserveTyped,
            include_fallback_english: true,
            enable_dynamic_date: true,
            enable_dynamic_numeric: true,
            enable_emoji_candidates: true,
            enable_history_learning: true,
            reset_mode_on_focus_in: false,
            enable_latin_mode_switch: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct KeyEvent {
    pub sym: u32,
    pub unicode: Option<char>,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub super_key: bool,
    pub surrounding_left: Option<String>,
}

impl KeyEvent {
    pub fn char_key(ch: char) -> Self {
        Self {
            sym: ch as u32,
            unicode: Some(ch),
            shift: ch.is_ascii_uppercase(),
            ctrl: false,
            alt: false,
            super_key: false,
            surrounding_left: None,
        }
    }

    pub fn special(sym: u32) -> Self {
        Self {
            sym,
            unicode: None,
            shift: false,
            ctrl: false,
            alt: false,
            super_key: false,
            surrounding_left: None,
        }
    }

    pub fn ctrl_char(ch: char) -> Self {
        Self {
            sym: ch.to_ascii_lowercase() as u32,
            unicode: Some(ch),
            shift: ch.is_ascii_uppercase(),
            ctrl: true,
            alt: false,
            super_key: false,
            surrounding_left: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreeditStyle {
    Normal,
    Underline,
    Highlight,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreeditSpan {
    pub text: String,
    pub style: PreeditStyle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateView {
    pub surface: String,
    pub annotation: String,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct ImeResponse {
    pub handled: bool,
    pub commit: String,
    /// Number of characters to delete immediately before cursor (for #4 commit Undo / re-convert).
    pub delete_surrounding_chars: usize,
    pub preedit: Vec<PreeditSpan>,
    pub cursor_pos: usize,
    pub candidates: Vec<CandidateView>,
    pub cand_cursor: usize,
    pub total_candidates: usize,
    pub mode_label: String,
    pub aux_up: String,
    pub selected_candidate: Option<usize>,
    pub committed_candidate: Option<usize>,
    pub zero_candidate_conversion: bool,
    pub undo_commit: bool,
    pub cancelled: bool,
}

#[derive(Debug, Clone)]
struct ConvertSegmentState {
    reading: String,
    candidates: Vec<RankedCandidate>,
    selected: usize,
    top_predicted: Option<String>,
}

#[derive(Debug, Clone)]
struct LastCommitInfo {
    committed_surface: String,
    reading: String,
    raw_ascii: String,
    explicit_okuri: Option<String>,
    history: Vec<CommitRecord>,
}

#[derive(Debug, Clone)]
enum Phase {
    Idle,
    /// Composing reading with mid-string cursor support + raw ASCII retention + optional SKK okuri.
    Composing {
        kana: String,
        /// Character index inside `kana` where `romaji` is currently inserted (0..=kana.chars().count()).
        cursor_char: usize,
        romaji: RomajiBuffer,
        /// Raw ASCII typed during this composing session (powers F9/F10 and Meltype bilingual `▽`!).
        raw_ascii: String,
        /// True if user typed uppercase mid-word (e.g. `TypeScript`, `GitHub`).
        explicit_camelcase: bool,
        /// Explicit SKK okuri buffer (non-None only after Shift mid-word in SkkHybrid on clean kana stem).
        okuri_kana: Option<String>,
        okuri_romaji: RomajiBuffer,
        /// Abbrev mode (`▽/`): raw ASCII reading lookup without romaji conversion.
        abbrev: bool,
        /// Cached dynamic prefix completion `(reading, top_surface)` when opt-in #6 is enabled.
        completion: Option<(String, String)>,
    },
    Converting {
        segments: Vec<ConvertSegmentState>,
        active_seg: usize,
        explicit_okuri: Option<String>,
        orig_reading: String,
        orig_raw_ascii: String,
        orig_abbrev: bool,
        left_context: String,
    },
    /// #7 True recursive user-dictionary registration: embeds a nested `ImeSession`!
    Registering {
        reading: String,
        committed: String,
        nested: Box<ImeSession>,
    },
}

#[derive(Debug, Clone)]
pub struct ImeSession {
    pub config: ImeConfig,
    pub mode: InputMode,
    pub romaji_rules: RomajiRules,
    pub keymap: KeyMap,
    phase: Phase,
    direct_romaji: RomajiBuffer,
    sticky_armed: bool,
    rolling_left: String,
    flash_aux: String,
    last_commit: Option<LastCommitInfo>,
    /// `last_commit` was recorded by the key event being handled.
    undo_recorded: bool,
    /// True when this session runs inside a recursive dictionary registration.
    is_nested: bool,
}

impl ImeSession {
    pub fn new(config: ImeConfig) -> Self {
        let mut romaji_rules = RomajiRules::default();
        romaji_rules.preset = config.romaji_preset;
        romaji_rules.punct = config.punct_style;
        romaji_rules.enable_z_symbols = config.enable_z_symbols;
        let initial_mode = config.initial_mode;
        Self {
            config,
            mode: initial_mode,
            romaji_rules,
            keymap: KeyMap::default(),
            phase: Phase::Idle,
            direct_romaji: RomajiBuffer::new(),
            sticky_armed: false,
            rolling_left: String::new(),
            flash_aux: String::new(),
            last_commit: None,
            undo_recorded: false,
            is_nested: false,
        }
    }

    pub fn sync_romaji_rules(&mut self) {
        self.romaji_rules.preset = self.config.romaji_preset;
        self.romaji_rules.punct = self.config.punct_style;
        self.romaji_rules.enable_z_symbols = self.config.enable_z_symbols;
    }

    pub fn toggle_latin_mode(&mut self) {
        self.reset();
        self.mode = match self.mode {
            InputMode::Latin | InputMode::FullwidthLatin => InputMode::Hiragana,
            _ => InputMode::Latin,
        };
    }

    pub fn set_style(&mut self, style: InputStyle) {
        if self.config.style != style {
            self.reset();
            self.config.style = style;
            self.flash_aux = match style {
                InputStyle::SkkHybrid => "モード切替: SKK派生ハイブリッド".to_string(),
                InputStyle::Standard => "モード切替: 通常IME".to_string(),
            };
        }
    }

    pub fn toggle_style(&mut self) {
        let next = match self.config.style {
            InputStyle::SkkHybrid => InputStyle::Standard,
            InputStyle::Standard => InputStyle::SkkHybrid,
        };
        self.set_style(next);
    }

    pub fn set_mode(&mut self, mode: InputMode) {
        self.reset();
        self.mode = mode;
    }

    pub fn focus_in(&mut self, surrounding_left: Option<&str>) {
        if self.config.reset_mode_on_focus_in {
            self.reset();
            self.mode = self.config.initial_mode;
        }
        if let Some(s) = surrounding_left {
            if !s.is_empty() {
                self.rolling_left = tail_chars(s, 80);
            }
        }
        // Undo survives a focus change only if the committed text is verifiably still before the cursor.
        if !self.undo_target_precedes(surrounding_left.unwrap_or("")) {
            self.last_commit = None;
        }
    }

    fn undo_target_precedes(&self, surrounding_left: &str) -> bool {
        self.last_commit.as_ref().is_some_and(|last| {
            surrounding_left.ends_with(&tail_chars(&last.committed_surface, 80))
        })
    }

    pub fn focus_out(&mut self) {
        self.reset();
    }

    pub fn reset(&mut self) {
        self.phase = Phase::Idle;
        self.direct_romaji.clear();
        self.sticky_armed = false;
        self.flash_aux.clear();
    }

    pub fn is_idle(&self) -> bool {
        matches!(self.phase, Phase::Idle) && self.direct_romaji.is_empty() && !self.sticky_armed
    }

    fn effective_left_context(&self, surrounding_left: Option<&str>) -> String {
        if let Some(s) = surrounding_left {
            if !s.is_empty() {
                return tail_chars(s, 80);
            }
        }
        self.rolling_left.clone()
    }

    fn append_rolling_left(&mut self, committed: &str) {
        if committed.is_empty() {
            return;
        }
        self.rolling_left.push_str(committed);
        if self.rolling_left.chars().count() > 96 {
            self.rolling_left = tail_chars(&self.rolling_left, 80);
        }
    }

    pub fn mode_label(&self) -> String {
        let base = match self.mode {
            InputMode::Hiragana => "あ",
            InputMode::Katakana => "ア",
            InputMode::Latin => "A",
            InputMode::FullwidthLatin => "Ａ",
        };
        match self.config.style {
            InputStyle::SkkHybrid => base.to_string(),
            InputStyle::Standard => format!("{base}[常]"),
        }
    }

    fn effective_page_size(&self) -> usize {
        if !self.config.custom_select_chars.is_empty() {
            let n = self.config.custom_select_chars.chars().count().clamp(1, 9);
            return self.config.page_size.clamp(1, n);
        }
        match self.config.select_keys {
            SelectKeys::Digits => self.config.page_size.clamp(1, 9),
            SelectKeys::HomeRow => self.config.page_size.clamp(1, HOME_ROW_KEYS.len()),
        }
    }

    fn label_for_index(&self, offset: usize) -> String {
        if !self.config.custom_select_chars.is_empty() {
            if let Some(c) = self.config.custom_select_chars.chars().nth(offset) {
                return c.to_string();
            }
        }
        match self.config.select_keys {
            SelectKeys::Digits => format!("{}", offset + 1),
            SelectKeys::HomeRow => HOME_ROW_KEYS
                .get(offset)
                .map(|c| c.to_string())
                .unwrap_or_else(|| format!("{}", offset + 1)),
        }
    }

    fn parse_select_key(&self, ch: char) -> Option<usize> {
        let ps = self.effective_page_size();
        if !self.config.custom_select_chars.is_empty() {
            let idx = self.config.custom_select_chars.chars().position(|k| k == ch)?;
            return if idx < ps { Some(idx) } else { None };
        }
        let idx = match self.config.select_keys {
            SelectKeys::Digits => {
                if ('1'..='9').contains(&ch) {
                    Some((ch as usize) - ('1' as usize))
                } else {
                    None
                }
            }
            SelectKeys::HomeRow => HOME_ROW_KEYS.iter().position(|&k| k == ch),
        }?;
        if idx < ps { Some(idx) } else { None }
    }

    pub fn select_candidate_on_page(
        &mut self,
        engine: &mut SuzuriSkkEngine,
        page_index: usize,
    ) -> ImeResponse {
        self.flash_aux.clear();
        let page_size = self.effective_page_size();
        let mut commit = String::new();
        let mut selected_candidate = None;
        let mut committed_candidate = None;
        let mut need_rerank_after = None;
        if let Phase::Converting {
            segments,
            active_seg,
            ..
        } = &mut self.phase
        {
            if let Some(seg) = segments.get_mut(*active_seg) {
                let page = seg.selected / page_size;
                let target = page * page_size + page_index;
                if target < seg.candidates.len() {
                    seg.selected = target;
                    selected_candidate = Some(target);
                    if segments.len() == 1 || *active_seg + 1 == segments.len() {
                        (commit, committed_candidate) = self.commit_converting(engine);
                    } else {
                        need_rerank_after = Some(*active_seg);
                        *active_seg += 1;
                    }
                }
            }
        }
        if let Some(idx) = need_rerank_after {
            self.rerank_trailing_segments(engine, idx);
        }
        let mut resp = self.build_response(true, commit, 0);
        resp.selected_candidate = selected_candidate;
        resp.committed_candidate = committed_candidate;
        resp
    }

    pub fn debug_snapshot(&self) -> ImeResponse {
        self.build_response(false, String::new(), 0)
    }

    pub fn handle_key(
        &mut self,
        engine: &mut SuzuriSkkEngine,
        user_dict: Option<&mut UserDictStore>,
        ev: &KeyEvent,
    ) -> ImeResponse {
        self.undo_recorded = false;
        let resp = self.dispatch_key(engine, user_dict, ev);
        // Text committed after the undo target (raw kana, symbols, ...) makes it unreachable.
        if !resp.commit.is_empty()
            && !(self.undo_recorded
                && self
                    .last_commit
                    .as_ref()
                    .is_some_and(|last| resp.commit.ends_with(&last.committed_surface)))
        {
            self.last_commit = None;
        }
        resp
    }

    fn dispatch_key(
        &mut self,
        engine: &mut SuzuriSkkEngine,
        user_dict: Option<&mut UserDictStore>,
        ev: &KeyEvent,
    ) -> ImeResponse {
        self.flash_aux.clear();

        if let Some(ref s) = ev.surrounding_left {
            if !s.is_empty() {
                self.rolling_left = tail_chars(s, 80);
            }
        }

        if ev.super_key {
            return self.build_response(false, String::new(), 0);
        }

        // Global hotkey: toggle SkkHybrid <-> Standard style (KeyMap customizable!)
        if self.keymap.matches(Action::ToggleStyle, ev) && !self.is_nested {
            self.toggle_style();
            return self.build_response(true, String::new(), 0);
        }

        // Global return to Hiragana from Latin / FullwidthLatin
        if self.keymap.matches(Action::ToHiraganaMode, ev) {
            if matches!(self.mode, InputMode::Latin | InputMode::FullwidthLatin) {
                self.mode = InputMode::Hiragana;
                return self.build_response(true, String::new(), 0);
            }
        }

        if ev.alt && !self.matches_any_alt_binding(ev) {
            return self.build_response(false, String::new(), 0);
        }

        // Latin mode passes everything through directly
        if self.mode == InputMode::Latin {
            if ev.sym == keysym::HENKAN || ev.sym == keysym::HIRAGANA_KATAKANA {
                self.mode = InputMode::Hiragana;
                return self.build_response(true, String::new(), 0);
            }
            if ev.sym == keysym::RETURN {
                self.rolling_left.clear();
                self.last_commit = None;
            } else if ev.sym == keysym::BACKSPACE {
                self.rolling_left.pop();
                self.last_commit = None;
            } else if !ev.ctrl {
                if let Some(ch) = ev.unicode {
                    if !ch.is_control() {
                        self.append_rolling_left(&ch.to_string());
                        self.last_commit = None;
                    }
                }
            }
            return self.build_response(false, String::new(), 0);
        }

        // Fullwidth Latin mode (`L` -> `Ａ`) converts printable ASCII to fullwidth directly
        if self.mode == InputMode::FullwidthLatin {
            if ev.sym == keysym::HENKAN || ev.sym == keysym::HIRAGANA_KATAKANA {
                self.mode = InputMode::Hiragana;
                return self.build_response(true, String::new(), 0);
            }
            if !ev.ctrl {
                if let Some(ch) = ev.unicode {
                    if ch >= ' ' && ch <= '~' {
                        let fw = ascii_to_fullwidth(&ch.to_string());
                        self.append_rolling_left(&fw);
                        self.last_commit = None;
                        return self.build_response(true, fw, 0);
                    }
                }
            }
            return self.build_response(false, String::new(), 0);
        }

        // #7 Recursive inline user-dictionary registration state
        if matches!(self.phase, Phase::Registering { .. }) {
            return self.handle_registering(engine, user_dict, ev);
        }

        // #4 Commit Undo / Re-conversion (KeyMap customizable!)
        if !self.is_nested
            && matches!(self.phase, Phase::Idle)
            && self.direct_romaji.is_empty()
            && self.keymap.matches(Action::UndoCommit, ev)
        {
            // The cursor may have moved since the commit; never delete text we did not commit.
            if ev
                .surrounding_left
                .as_deref()
                .is_some_and(|s| !s.is_empty() && !self.undo_target_precedes(s))
            {
                self.last_commit = None;
            }
            if let Some(last) = self.last_commit.take() {
                for record in last.history.into_iter().rev() {
                    engine.undo_commit(record);
                }
                let del_chars = last.committed_surface.chars().count();
                // Trim rolling_left by committed suffix if it matches
                if self.rolling_left.ends_with(&last.committed_surface) {
                    let new_len = self.rolling_left.len() - last.committed_surface.len();
                    self.rolling_left.truncate(new_len);
                }
                let mut kana = last.reading.clone();
                if let Some(ref ok) = last.explicit_okuri {
                    kana.push_str(ok);
                }
                let c_len = kana.chars().count();
                self.phase = Phase::Composing {
                    kana,
                    cursor_char: c_len,
                    romaji: RomajiBuffer::new(),
                    raw_ascii: last.raw_ascii,
                    explicit_camelcase: false,
                    okuri_kana: None,
                    okuri_romaji: RomajiBuffer::new(),
                    abbrev: false,
                    completion: None,
                };
                self.flash_aux = "直前の確定を取り消しました".to_string();
                let mut resp = self.build_response(true, String::new(), del_chars);
                resp.undo_commit = true;
                return resp;
            }
        }

        // Post-hoc Retroactive Conversion (`Action::RetroConvert`, default `Ctrl+Shift+Space`):
        // Recovers when the user forgot Shift and typed hiragana directly into the app!
        if !self.is_nested
            && matches!(self.phase, Phase::Idle)
            && self.keymap.matches(Action::RetroConvert, ev)
        {
            if let Some(resp) = self.try_retro_convert(engine, ev.surrounding_left.as_deref()) {
                return resp;
            }
            return self.build_response(true, String::new(), 0);
        }

        match self.config.style {
            InputStyle::SkkHybrid => self.handle_skk_hybrid(engine, user_dict, ev),
            InputStyle::Standard => self.handle_standard(engine, user_dict, ev),
        }
    }

    // -------------------------------------------------------------------------
    // Mode 1: SKK-Derived Hybrid (`SkkHybrid`)
    // -------------------------------------------------------------------------

    fn handle_skk_hybrid(
        &mut self,
        engine: &mut SuzuriSkkEngine,
        user_dict: Option<&mut UserDictStore>,
        ev: &KeyEvent,
    ) -> ImeResponse {
        match self.phase {
            Phase::Idle => self.skk_handle_idle(ev),
            Phase::Composing { .. } => self.skk_handle_composing(engine, ev),
            Phase::Converting { .. } => self.skk_handle_converting(engine, user_dict, ev),
            Phase::Registering { .. } => self.build_response(false, String::new(), 0),
        }
    }

    fn skk_handle_idle(&mut self, ev: &KeyEvent) -> ImeResponse {
        if ev.ctrl {
            match ev.sym {
                0x0067 => {
                    if !self.direct_romaji.is_empty() || self.sticky_armed {
                        self.direct_romaji.clear();
                        self.sticky_armed = false;
                        return self.build_response(true, String::new(), 0);
                    }
                    return self.build_response(false, String::new(), 0);
                }
                0x006a => {
                    let flushed = self.direct_romaji.flush_for_convert();
                    let out = self.apply_kana_mode(&flushed);
                    self.sticky_armed = false;
                    self.mode = InputMode::Hiragana;
                    self.append_rolling_left(&out);
                    return self.build_response(true, out, 0);
                }
                _ => return self.build_response(false, String::new(), 0),
            }
        }

        match ev.sym {
            keysym::BACKSPACE => {
                if self.sticky_armed {
                    self.sticky_armed = false;
                    return self.build_response(true, String::new(), 0);
                }
                if self.direct_romaji.pop_char() {
                    return self.build_response(true, String::new(), 0);
                }
                self.rolling_left.pop();
                self.last_commit = None;
                return self.build_response(false, String::new(), 0);
            }
            keysym::RETURN => {
                self.sticky_armed = false;
                if !self.direct_romaji.is_empty() {
                    let raw = self.direct_romaji.flush_all();
                    let out = self.apply_kana_mode(&raw);
                    self.append_rolling_left(&out);
                    return self.build_response(true, out, 0);
                }
                self.rolling_left.clear();
                self.last_commit = None;
                return self.build_response(false, String::new(), 0);
            }
            keysym::ESCAPE => {
                if !self.direct_romaji.is_empty() || self.sticky_armed {
                    self.direct_romaji.clear();
                    self.sticky_armed = false;
                    return self.build_response(true, String::new(), 0);
                }
                return self.build_response(false, String::new(), 0);
            }
            keysym::LEFT | keysym::RIGHT | keysym::UP | keysym::DOWN | keysym::HOME | keysym::END => {
                if ev.surrounding_left.as_deref().unwrap_or("").is_empty() {
                    self.rolling_left.clear();
                }
                self.last_commit = None;
                return self.build_response(false, String::new(), 0);
            }
            _ => {}
        }

        // Non-printable Latin mode switch keys (e.g. hardware `Eisu_toggle`) — gated by config + KeyMap!
        if self.config.enable_latin_mode_switch && ev.unicode.is_none() {
            if self.keymap.matches(Action::ModeFullwidthLatin, ev) {
                let flushed = self.direct_romaji.flush_for_convert();
                let out = self.apply_kana_mode(&flushed);
                self.append_rolling_left(&out);
                self.sticky_armed = false;
                self.mode = InputMode::FullwidthLatin;
                return self.build_response(true, out, 0);
            }
            if self.keymap.matches(Action::ModeLatin, ev) {
                let flushed = self.direct_romaji.flush_for_convert();
                let out = self.apply_kana_mode(&flushed);
                self.append_rolling_left(&out);
                self.sticky_armed = false;
                self.mode = InputMode::Latin;
                return self.build_response(true, out, 0);
            }
        }

        let Some(ch) = ev.unicode else {
            return self.build_response(false, String::new(), 0);
        };
        if ch.is_control() {
            return self.build_response(false, String::new(), 0);
        }

        // Sticky shift check (KeyMap customizable OR config.sticky_shift)
        let is_sticky_key = self.keymap.matches(Action::StickyShift, ev)
            || (self.config.sticky_shift == Some(ch) && !ev.shift);
        if is_sticky_key {
            let flushed = self.direct_romaji.flush_for_convert();
            if self.sticky_armed {
                self.sticky_armed = false;
                let mut out = self.apply_kana_mode(&flushed);
                out.push(ch);
                self.append_rolling_left(&out);
                return self.build_response(true, out, 0);
            } else {
                let out = self.apply_kana_mode(&flushed);
                self.append_rolling_left(&out);
                self.sticky_armed = true;
                return self.build_response(true, out, 0);
            }
        }

        // SKK command keys when sticky is NOT armed and direct_romaji has no prefix conflict
        let no_romaji_conflict =
            self.direct_romaji.is_empty() || self.direct_romaji.pending() == "n";
        if !self.sticky_armed && no_romaji_conflict {
            if self.config.enable_latin_mode_switch
                && self.keymap.matches(Action::ModeFullwidthLatin, ev)
            {
                let flushed = self.direct_romaji.flush_for_convert();
                let out = self.apply_kana_mode(&flushed);
                self.append_rolling_left(&out);
                self.mode = InputMode::FullwidthLatin;
                return self.build_response(true, out, 0);
            }
            if self.keymap.matches(Action::ToggleKatakana, ev) {
                let flushed = self.direct_romaji.flush_for_convert();
                let out = self.apply_kana_mode(&flushed);
                self.append_rolling_left(&out);
                self.mode = match self.mode {
                    InputMode::Hiragana => InputMode::Katakana,
                    _ => InputMode::Hiragana,
                };
                return self.build_response(true, out, 0);
            }
            if self.config.enable_latin_mode_switch && self.keymap.matches(Action::ModeLatin, ev) {
                let flushed = self.direct_romaji.flush_for_convert();
                let out = self.apply_kana_mode(&flushed);
                self.append_rolling_left(&out);
                self.mode = InputMode::Latin;
                return self.build_response(true, out, 0);
            }
            if self.keymap.matches(Action::StartAbbrev, ev) {
                let flushed = self.direct_romaji.flush_for_convert();
                let out = self.apply_kana_mode(&flushed);
                self.append_rolling_left(&out);
                self.phase = Phase::Composing {
                    kana: String::new(),
                    cursor_char: 0,
                    romaji: RomajiBuffer::new(),
                    raw_ascii: String::new(),
                    explicit_camelcase: false,
                    okuri_kana: None,
                    okuri_romaji: RomajiBuffer::new(),
                    abbrev: true,
                    completion: None,
                };
                return self.build_response(true, out, 0);
            }
        }

        // Shift + letter OR sticky_armed + letter/digit:
        // Respect `config.shift_action` when triggered via Shift (not StickyShift `;`).
        let is_shift_alpha = ch.is_ascii_uppercase() && ch.is_ascii_alphabetic() && !self.sticky_armed;
        if is_shift_alpha {
            match self.config.shift_action {
                ShiftAction::DirectAscii => {
                    let flushed = self.direct_romaji.flush_for_convert();
                    let mut out = self.apply_kana_mode(&flushed);
                    self.direct_romaji.clear();
                    out.push(ch);
                    self.append_rolling_left(&out);
                    return self.build_response(true, out, 0);
                }
                ShiftAction::ToggleLatin => {
                    let flushed = self.direct_romaji.flush_for_convert();
                    let mut out = self.apply_kana_mode(&flushed);
                    self.direct_romaji.clear();
                    self.mode = InputMode::Latin;
                    out.push(ch);
                    self.append_rolling_left(&out);
                    return self.build_response(true, out, 0);
                }
                ShiftAction::StartConversion => {}
            }
        }

        let start_henkan = (ch.is_ascii_uppercase() && ch.is_ascii_alphabetic())
            || (self.sticky_armed && (ch.is_ascii_alphabetic() || ch.is_ascii_digit()));
        if start_henkan {
            self.sticky_armed = false;
            let flushed = self.direct_romaji.flush_for_convert();
            let pre_commit = self.apply_kana_mode(&flushed);
            self.direct_romaji.clear();
            self.append_rolling_left(&pre_commit);

            let mut romaji = RomajiBuffer::new();
            let kana = if ch.is_ascii_digit() {
                ch.to_string()
            } else {
                romaji.push_char_with(&self.romaji_rules, ch.to_ascii_lowercase())
            };
            let cursor_char = kana.chars().count();
            let mut raw_ascii = String::new();
            // Preserve exact typed casing (Shift+H -> 'H', StickyShift ; + h -> 'h', ; + Shift+H -> 'H')
            raw_ascii.push(ch);
            self.phase = Phase::Composing {
                kana,
                cursor_char,
                romaji,
                raw_ascii,
                explicit_camelcase: false,
                okuri_kana: None,
                okuri_romaji: RomajiBuffer::new(),
                abbrev: false,
                completion: None,
            };
            self.last_commit = None;
            return self.build_response(true, pre_commit, 0);
        }

        // Normal direct romaji / z-symbol / punctuation input
        self.sticky_armed = false;
        self.last_commit = None;
        if ch.is_ascii_alphabetic()
            || matches!(
                ch,
                ',' | '.' | '-' | '[' | ']' | '\'' | '!' | '?' | '(' | ')' | '~' | '/' | ' '
            )
        {
            // Keep `z ` / `z/` working when pending == "z", otherwise let space pass directly
            if ch == ' ' && self.direct_romaji.pending() != "z" {
                let flushed = self.direct_romaji.flush_for_convert();
                let mut out = self.apply_kana_mode(&flushed);
                self.direct_romaji.clear();
                out.push(' ');
                self.append_rolling_left(&out);
                return self.build_response(true, out, 0);
            }
            let hira = self
                .direct_romaji
                .push_char_with(&self.romaji_rules, ch.to_ascii_lowercase());
            let out = self.apply_kana_mode(&hira);
            self.append_rolling_left(&out);
            return self.build_response(true, out, 0);
        }

        let flushed = self.direct_romaji.flush_for_convert();
        let mut out = self.apply_kana_mode(&flushed);
        self.direct_romaji.clear();
        out.push(ch);
        self.append_rolling_left(&out);
        self.build_response(true, out, 0)
    }

    fn skk_handle_composing(&mut self, engine: &mut SuzuriSkkEngine, ev: &KeyEvent) -> ImeResponse {
        // Cancel `▽` back to Idle (KeyMap customizable)
        if self.keymap.matches(Action::Cancel, ev) {
            self.phase = Phase::Idle;
            self.sticky_armed = false;
            return self.cancelled_response();
        }

        // #1 Function keys F6-F10 (KeyMap customizable!)
        if let Some(fn_sym) = self.matched_fn_key(ev) {
            let out = self.commit_composing_with_fn_key(fn_sym);
            return self.build_response(true, out, 0);
        }

        // #6 Opt-in Dynamic Completion (Japanese + English prefix completion on `Tab`!)
        if self.config.enable_dynamic_completion && self.keymap.matches(Action::DynamicComplete, ev) {
            let mut completed = false;
            if let Phase::Composing {
                kana,
                cursor_char,
                romaji,
                raw_ascii,
                explicit_camelcase,
                completion,
                ..
            } = &mut self.phase
            {
                if let Some((comp_reading, _)) = completion.take() {
                    romaji.clear();
                    if comp_reading.is_ascii() {
                        *raw_ascii = comp_reading.clone();
                        *explicit_camelcase = comp_reading
                            .chars()
                            .skip(1)
                            .any(|c| c.is_ascii_uppercase());
                        *kana = comp_reading;
                        *cursor_char = kana.chars().count();
                    } else {
                        *kana = comp_reading;
                        *cursor_char = kana.chars().count();
                    }
                    completed = true;
                }
            }
            if completed {
                self.refresh_completion(engine);
                return self.build_response(true, String::new(), 0);
            }
        }

        // #3 Mid-string cursor movement in `Composing`
        if self.handle_composing_cursor_keys(ev) {
            return self.build_response(true, String::new(), 0);
        }

        // Enter or Ctrl-j commits raw reading without conversion (KeyMap customizable)
        if self.keymap.matches(Action::Commit, ev) {
            let commit = self.extract_and_clear_composing_for_raw_commit();
            self.append_rolling_left(&commit);
            return self.build_response(true, commit, 0);
        }

        // Backspace / Delete
        if ev.sym == keysym::BACKSPACE || ev.sym == keysym::DELETE {
            if ev.sym == keysym::BACKSPACE && self.sticky_armed {
                self.sticky_armed = false;
                return self.build_response(true, String::new(), 0);
            }
            self.handle_composing_erase(ev.sym == keysym::DELETE);
            self.refresh_completion(engine);
            return self.build_response(true, String::new(), 0);
        }

        // Space or Henkan triggers conversion (KeyMap customizable)
        if self.keymap.matches(Action::Convert, ev) {
            return self.skk_trigger_convert(engine, ev.surrounding_left.as_deref());
        }

        // Japanese reading -> English translation (`Action::JaToEnConvert`, default `Ctrl+e`)
        if self.keymap.matches(Action::JaToEnConvert, ev) {
            return self.skk_trigger_ja_to_en(engine, ev.surrounding_left.as_deref());
        }

        // Dedicated Emoji & Kaomoji picker (`Action::EmojiConvert`, default `Ctrl+Shift+E`)
        if self.keymap.matches(Action::EmojiConvert, ev) {
            return self.skk_trigger_emoji_convert(engine, ev.surrounding_left.as_deref());
        }

        let Some(ch) = ev.unicode else {
            return self.build_response(true, String::new(), 0);
        };
        if ev.ctrl || ch.is_control() {
            return self.build_response(true, String::new(), 0);
        }

        // Abbrev mode (`▽/`): accept raw ASCII directly at cursor
        let is_abbrev = matches!(self.phase, Phase::Composing { abbrev: true, .. });
        if is_abbrev {
            if let Phase::Composing {
                kana,
                cursor_char,
                raw_ascii,
                ..
            } = &mut self.phase
            {
                insert_at_char(kana, *cursor_char, &ch.to_string());
                *cursor_char += 1;
                raw_ascii.push(ch);
            }
            self.refresh_completion(engine);
            return self.build_response(true, String::new(), 0);
        }

        // `ToggleKatakana` (`q`) in `▽` converts composing buffer directly to Katakana and commits
        if self.keymap.matches(Action::ToggleKatakana, ev) && !self.sticky_armed {
            let can_q = match &self.phase {
                Phase::Composing {
                    kana,
                    romaji,
                    okuri_kana,
                    ..
                } => {
                    okuri_kana.is_none()
                        && !is_romaji_broken(kana, romaji.pending())
                        && (romaji.is_empty() || romaji.pending() == "n")
                }
                _ => false,
            };
            if can_q {
                let text = self.extract_composing_text();
                let out = match self.mode {
                    InputMode::Hiragana => hira_to_kata(&text),
                    _ => text,
                };
                self.phase = Phase::Idle;
                self.append_rolling_left(&out);
                return self.build_response(true, out, 0);
            }
        }

        // Sticky shift mid-word arms explicit SKK okuri
        if self.keymap.matches(Action::StickyShift, ev)
            || (self.config.sticky_shift == Some(ch) && !ev.shift)
        {
            self.sticky_armed = !self.sticky_armed;
            return self.build_response(true, String::new(), 0);
        }

        // Shift + letter (or sticky_armed + letter) mid-word:
        // - If stem is already broken romaji / ASCII (Meltype bilingual, e.g. `Type` + `S` -> `TypeScript`,
        //   `Git` + `H` -> `GitHub`), keep typing CamelCase English cleanly!
        // - If stem is clean Japanese kana (e.g. `と` + `R` -> `▽と*る`), trigger explicit SKK okuri!
        let mid_shift_alpha =
            (ch.is_ascii_uppercase() || (self.sticky_armed && ch.is_ascii_alphabetic()))
                && ch.is_ascii_alphabetic();
        if mid_shift_alpha {
            let sticky_was_armed = self.sticky_armed;
            self.sticky_armed = false;
            let mut auto_convert = false;
            let rules = &self.romaji_rules;
            let bilingual_on = self.config.enable_bilingual_shift;

            if let Phase::Composing {
                kana,
                cursor_char,
                romaji,
                raw_ascii,
                explicit_camelcase,
                okuri_kana,
                okuri_romaji,
                ..
            } = &mut self.phase
            {
                let stem_is_broken_or_ascii = romaji.had_dropped_alpha()
                    || is_romaji_broken(kana, romaji.pending())
                    || kana.chars().any(|c| c.is_ascii());

                if (bilingual_on && !sticky_was_armed && stem_is_broken_or_ascii)
                    || !self.config.allow_explicit_okuri
                {
                    // Meltype CamelCase English continuation (or explicit okuri disabled)
                    *explicit_camelcase = true;
                    raw_ascii.push(ch);
                    let emitted = romaji.push_char_with(&rules, ch.to_ascii_lowercase());
                    if !emitted.is_empty() {
                        insert_at_char(kana, *cursor_char, &emitted);
                        *cursor_char += emitted.chars().count();
                    }
                } else {
                    // Classic SKK explicit okuri on clean kana stem
                    let fl = romaji.flush_for_convert();
                    if !fl.is_empty() {
                        insert_at_char(kana, *cursor_char, &fl);
                        *cursor_char += fl.chars().count();
                    }
                    if !kana.is_empty() {
                        if romaji.pending().len() == 1
                            && romaji.pending().chars().next() == Some(ch.to_ascii_lowercase())
                        {
                            insert_at_char(kana, *cursor_char, "っ");
                            *cursor_char += 1;
                            romaji.clear();
                        }
                        let ok_buf = okuri_kana.get_or_insert_with(String::new);
                        let emitted = okuri_romaji.push_char_with(&rules, ch.to_ascii_lowercase());
                        if !emitted.is_empty() {
                            ok_buf.push_str(&emitted);
                            if okuri_romaji.is_empty() {
                                auto_convert = true;
                            }
                        }
                    } else {
                        // First consonant still pending (e.g. `Shift+V` + `Shift+S` => `VS`)
                        if !raw_ascii.is_empty() && ch.is_ascii_uppercase() {
                            *explicit_camelcase = true;
                            if let Some(first) = raw_ascii.chars().next() {
                                let mut rebuilt = String::with_capacity(raw_ascii.len() + 1);
                                rebuilt.push(first.to_ascii_uppercase());
                                rebuilt.push_str(&raw_ascii[first.len_utf8()..]);
                                *raw_ascii = rebuilt;
                            }
                        }
                        raw_ascii.push(ch);
                        let emitted = romaji.push_char_with(&rules, ch.to_ascii_lowercase());
                        if !emitted.is_empty() {
                            insert_at_char(kana, *cursor_char, &emitted);
                            *cursor_char += emitted.chars().count();
                        }
                    }
                }
            }
            if auto_convert {
                return self.skk_trigger_convert(engine, ev.surrounding_left.as_deref());
            }
            self.refresh_completion(engine);
            return self.build_response(true, String::new(), 0);
        }

        // Normal char inside `▽`
        self.sticky_armed = false;
        let mut auto_convert = false;
        let rules = &self.romaji_rules;
        if let Phase::Composing {
            kana,
            cursor_char,
            romaji,
            raw_ascii,
            okuri_kana,
            okuri_romaji,
            ..
        } = &mut self.phase
        {
            if let Some(ok_buf) = okuri_kana {
                let emitted = okuri_romaji.push_char_with(&rules, ch.to_ascii_lowercase());
                if !emitted.is_empty() {
                    ok_buf.push_str(&emitted);
                    if okuri_romaji.is_empty() {
                        auto_convert = true;
                    }
                }
            } else {
                raw_ascii.push(ch);
                if ch.is_ascii_digit() {
                    let fl = romaji.flush_all();
                    if !fl.is_empty() {
                        insert_at_char(kana, *cursor_char, &fl);
                        *cursor_char += fl.chars().count();
                    }
                    insert_at_char(kana, *cursor_char, &ch.to_string());
                    *cursor_char += 1;
                } else {
                    let emitted = romaji.push_char_with(&rules, ch.to_ascii_lowercase());
                    if !emitted.is_empty() {
                        insert_at_char(kana, *cursor_char, &emitted);
                        *cursor_char += emitted.chars().count();
                    }
                }
            }
        }
        if auto_convert {
            return self.skk_trigger_convert(engine, ev.surrounding_left.as_deref());
        }
        self.refresh_completion(engine);
        self.build_response(true, String::new(), 0)
    }

    fn skk_trigger_convert(
        &mut self,
        engine: &SuzuriSkkEngine,
        surrounding_left: Option<&str>,
    ) -> ImeResponse {
        let (reading, raw_ascii, explicit_camelcase, romaji_broken, explicit_okuri, abbrev) =
            match &mut self.phase {
                Phase::Composing {
                    kana,
                    cursor_char,
                    romaji,
                    raw_ascii,
                    explicit_camelcase,
                    okuri_kana,
                    okuri_romaji,
                    abbrev,
                    ..
                } => {
                    let broken = !*abbrev
                        && (romaji.had_dropped_alpha() || is_romaji_broken(kana, romaji.pending()));
                    if !*abbrev {
                        let fl = romaji.flush_for_convert();
                        if !fl.is_empty() {
                            insert_at_char(kana, *cursor_char, &fl);
                            *cursor_char += fl.chars().count();
                        }
                        if let Some(ok) = okuri_kana {
                            ok.push_str(&okuri_romaji.flush_for_convert());
                        }
                    }
                    (
                        kana.clone(),
                        raw_ascii.clone(),
                        *explicit_camelcase,
                        broken,
                        okuri_kana.clone(),
                        *abbrev,
                    )
                }
                _ => return self.build_response(false, String::new(), 0),
            };

        if reading.is_empty() && raw_ascii.is_empty() {
            self.phase = Phase::Idle;
            return self.build_response(true, " ".to_string(), 0);
        }

        let left_ctx = self.effective_left_context(surrounding_left);
        let mut ranked: Vec<RankedCandidate> = Vec::new();

        // 1. Dynamic numeric conversion (#10: e.g. `2026ねん`, `300えん`)
        if self.config.enable_dynamic_numeric && !abbrev && explicit_okuri.is_none() {
            let num_cands = dynamic_numeric_candidates(engine, &left_ctx, &reading);
            ranked.extend(num_cands);
        }

        // 2 & 3. Unified Bilingual Neural Reranking (SZSK0009 / v10) OR Legacy Fusion Fallback!
        let use_bilingual = self.config.enable_bilingual_shift
            && !abbrev
            && explicit_okuri.is_none()
            && !raw_ascii.is_empty();
        let unified_v10 = use_bilingual
            && engine
                .model
                .as_ref()
                .is_some_and(|m| m.is_bilingual_aware());

        if unified_v10 {
            let en_extra = build_bilingual_english_candidates(
                engine,
                &raw_ascii,
                romaji_broken,
                explicit_camelcase,
                self.config.bilingual_case_policy,
                self.config.include_fallback_english,
                true,
            );
            // Remember preferred casing (first emitted form per lowercase word) so secondary
            // case variants (`rust` vs `Rust`, `hello` vs `Hello`) respect `BilingualCasePolicy`
            // without ever inflating English scores against Japanese candidates.
            let mut preferred_case: Vec<(String, String)> = Vec::new();
            for ec in &en_extra {
                let k = ec.surface.to_ascii_lowercase();
                if !preferred_case.iter().any(|(ek, _)| ek == &k) {
                    preferred_case.push((k, ec.surface.clone()));
                }
            }
            let req = ConvertRequest {
                left_context: &left_ctx,
                global_context: &[],
                reading: if romaji_broken && !en_extra.is_empty() {
                    ""
                } else {
                    &reading
                },
                okuri: explicit_okuri.as_deref(),
                allow_implicit_okuri: Some(
                    self.config.allow_implicit_okuri && explicit_okuri.is_none() && !abbrev,
                ),
            };
            let unified_cands = engine.convert_with_extra_candidates(&req, en_extra);
            for mut c in unified_cands {
                if c.candidate.source == CandidateSource::EnglishDict {
                    let k = c.candidate.surface.to_ascii_lowercase();
                    if let Some((_, pref)) = preferred_case.iter().find(|(ek, _)| ek == &k) {
                        if &c.candidate.surface != pref {
                            c.total_score -= 1.20;
                        }
                    }
                }
                if !ranked.iter().any(|x| x.candidate.surface == c.candidate.surface) {
                    ranked.push(c);
                }
            }
        } else {
            // Legacy / no-model path (still uses 50k EnglishLexicon + SymSpell typo correction!)
            let en_cands = if use_bilingual {
                generate_bilingual_english_candidates(
                    engine,
                    &left_ctx,
                    &raw_ascii,
                    romaji_broken,
                    explicit_camelcase,
                    self.config.bilingual_case_policy,
                    self.config.include_fallback_english,
                )
            } else {
                Vec::new()
            };

            let jp_cands = if !romaji_broken || en_cands.is_empty() {
                let req = ConvertRequest {
                    left_context: &left_ctx,
                    global_context: &[],
                    reading: &reading,
                    okuri: explicit_okuri.as_deref(),
                    allow_implicit_okuri: Some(
                        self.config.allow_implicit_okuri && explicit_okuri.is_none() && !abbrev,
                    ),
                };
                engine.convert(&req)
            } else {
                Vec::new()
            };
            let jp_has_real_word = jp_cands
                .iter()
                .any(|c| c.candidate.source != CandidateSource::Fallback);

            for c in jp_cands {
                if !ranked.iter().any(|x| x.candidate.surface == c.candidate.surface) {
                    ranked.push(c);
                }
            }

            for mut ec in en_cands {
                if !jp_has_real_word && ec.total_score > 0.0 {
                    ec.total_score += 3.5;
                }
                if !ranked.iter().any(|x| x.candidate.surface == ec.candidate.surface) {
                    ranked.push(ec);
                }
            }
        }

        // 4. SKK-Hybrid OOV Rescue (zero overhead on normal dictionary hits!):
        //    (a) Automatic trailing particle/auxiliary stripping (`▽しゃしんを` -> `写真を`, `▽とるから` -> `取るから`)
        //    (b) Automatic 2–4 segment compound fallback (`▽にほんごにゅうりょく` -> `日本語入力`)
        if !abbrev
            && explicit_okuri.is_none()
            && !romaji_broken
            && reading.chars().count() >= 3
            && reading.chars().all(suzuri_skk::dict::is_hiragana)
        {
            let has_strong_lexical = ranked.iter().any(|r| {
                let is_fallback_ascii = r.candidate.annotation.as_deref() == Some("[英字]")
                    && r.total_score < 0.0;
                if is_fallback_ascii || r.candidate.source == CandidateSource::Fallback {
                    return false;
                }
                if r.candidate.source == CandidateSource::EnglishDict {
                    return r.candidate.dict_prior >= 0.45;
                }
                true
            });
            if !has_strong_lexical {
                let allow_implicit = self.config.allow_implicit_okuri;
                let max_fb_score = ranked
                    .iter()
                    .map(|r| r.total_score)
                    .fold(0.0f32, f32::max);
                let mut rescued: Vec<RankedCandidate> = Vec::new();

                // (a) Trailing particle/auxiliary stripping (longest-first)
                const TRAILING_PARTICLES: &[&str] = &[
                    "でした", "ました", "ません", "から", "まで", "より", "ほど", "だけ", "しか",
                    "ので", "のに", "けど", "って", "です", "ます", "は", "が", "を", "に", "へ",
                    "で", "と", "も", "の", "や", "か", "よ", "ね",
                ];
                for &part in TRAILING_PARTICLES {
                    if let Some(stem) = reading.strip_suffix(part) {
                        if stem.chars().count() < 2 {
                            continue;
                        }
                        let probe = engine.dict.generate_candidates(stem, None, allow_implicit, 6);
                        if !probe
                            .iter()
                            .any(|c| c.source != CandidateSource::Fallback)
                        {
                            continue;
                        }
                        let stem_req = ConvertRequest {
                            left_context: &left_ctx,
                            global_context: &[],
                            reading: stem,
                            okuri: None,
                            allow_implicit_okuri: Some(allow_implicit),
                        };
                        let stem_ranked = engine.convert(&stem_req);
                        let mut added = 0usize;
                        for (rank_idx, mut sr) in stem_ranked.into_iter().enumerate() {
                            if sr.candidate.source == CandidateSource::Fallback {
                                continue;
                            }
                            sr.candidate.surface.push_str(part);
                            sr.candidate.okuri = Some(part.to_string());
                            sr.candidate.reading = reading.clone();
                            sr.total_score = max_fb_score + 6.0 - 0.15 * (rank_idx as f32);
                            rescued.push(sr);
                            added += 1;
                            if added >= 8 {
                                break;
                            }
                        }
                        if added > 0 {
                            break;
                        }
                    }
                }

                // (b) 2–4 segment compound fallback (`▽にほんごにゅうりょく` -> `日本語入力`)
                if rescued.is_empty() {
                    let segs = segment_reading(engine, &reading);
                    if segs.len() >= 2 && segs.len() <= 4 {
                        let mut running_left = left_ctx.clone();
                        let mut seg_results: Vec<Vec<RankedCandidate>> = Vec::with_capacity(segs.len());
                        let mut real_seg_count = 0usize;
                        for s in &segs {
                            let cands = convert_segment(engine, &running_left, s);
                            if let Some(top) = cands.first() {
                                if top.candidate.source != CandidateSource::Fallback {
                                    real_seg_count += 1;
                                }
                                running_left.push_str(&top.candidate.surface);
                            }
                            seg_results.push(cands);
                        }
                        if real_seg_count >= 1 {
                            let top_joined: String = seg_results
                                .iter()
                                .filter_map(|v| v.first())
                                .map(|c| c.candidate.surface.as_str())
                                .collect();
                            if !top_joined.is_empty() && top_joined != reading {
                                rescued.push(RankedCandidate {
                                    candidate: suzuri_skk::Candidate {
                                        surface: top_joined.clone(),
                                        stem: top_joined.clone(),
                                        okuri: None,
                                        reading: reading.clone(),
                                        annotation: Some("連文節".to_string()),
                                        dict_prior: 0.95,
                                        freq_prior: 0.0,
                                        is_explicit_okuri: false,
                                        source: CandidateSource::SystemDict,
                                        kind: suzuri_skk::CandidateKind::Word,
                                    },
                                    total_score: max_fb_score + 5.5,
                                    neural_score: 0.0,
                                    history: Default::default(),
                                });
                                // Also provide up to 2 runner-up compound variants from segment #2 alternatives
                                let mut alt_count = 0usize;
                                for (si, v) in seg_results.iter().enumerate() {
                                    if alt_count >= 2 {
                                        break;
                                    }
                                    if let Some(alt) = v.get(1) {
                                        if alt.candidate.source != CandidateSource::Fallback {
                                            let mut joined = String::new();
                                            for (sj, vj) in seg_results.iter().enumerate() {
                                                let chosen = if sj == si {
                                                    alt.candidate.surface.as_str()
                                                } else {
                                                    vj.first()
                                                        .map(|c| c.candidate.surface.as_str())
                                                        .unwrap_or("")
                                                };
                                                joined.push_str(chosen);
                                            }
                                            if !joined.is_empty()
                                                && joined != top_joined
                                                && joined != reading
                                                && !rescued
                                                    .iter()
                                                    .any(|r| r.candidate.surface == joined)
                                            {
                                                alt_count += 1;
                                                rescued.push(RankedCandidate {
                                                    candidate: suzuri_skk::Candidate {
                                                        surface: joined.clone(),
                                                        stem: joined,
                                                        okuri: None,
                                                        reading: reading.clone(),
                                                        annotation: Some("連文節".to_string()),
                                                        dict_prior: 0.80,
                                                        freq_prior: 0.0,
                                                        is_explicit_okuri: false,
                                                        source: CandidateSource::SystemDict,
                                                        kind: suzuri_skk::CandidateKind::Word,
                                                    },
                                                    total_score: max_fb_score
                                                        + 5.2
                                                        - 0.2 * (alt_count as f32),
                                                    neural_score: 0.0,
                                                    history: Default::default(),
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                for rc in rescued {
                    if !ranked
                        .iter()
                        .any(|x| x.candidate.surface == rc.candidate.surface)
                    {
                        ranked.push(rc);
                    }
                }
            }
        }

        // 4b. Katakana loanword -> English Layer-K (`▽てくのろじー` -> `テクノロジー`, `technology`, `Technology`)
        // Unobtrusively placed cleanly behind Japanese #1 (and adapts via MRU/correction if selected!).
        if self.config.enable_bilingual_shift
            && !abbrev
            && explicit_okuri.is_none()
            && !romaji_broken
            && !engine.dict.ja_en.is_empty()
        {
            let k_words = engine.dict.ja_en.lookup_katakana(&reading);
            if !k_words.is_empty() {
                let top_score = ranked
                    .iter()
                    .map(|r| r.total_score)
                    .fold(f32::NEG_INFINITY, f32::max);
                let base_top = if top_score.is_finite() { top_score } else { 0.0 };
                let hist_q = engine.history.prepare_query(&reading, &left_ctx, &[]);
                let mut rank_offset = 0usize;
                for en in k_words.iter().take(2) {
                    let mut forms: Vec<String> = vec![(*en).clone()];
                    if let Some(first) = en.chars().next() {
                        if first.is_ascii_lowercase() {
                            let mut cap = String::with_capacity(en.len());
                            cap.push(first.to_ascii_uppercase());
                            cap.push_str(&en[first.len_utf8()..]);
                            forms.push(cap);
                        }
                    }
                    for surf in forms {
                        if ranked.iter().any(|x| x.candidate.surface == surf) {
                            continue;
                        }
                        let h = hist_q(&surf);
                        let sc = base_top
                            - 0.35
                            - 0.15 * (rank_offset as f32)
                            + engine.config.w_mru * h.mru_score
                            + engine.config.w_correction * h.correction_delta;
                        ranked.push(RankedCandidate {
                            candidate: suzuri_skk::Candidate {
                                surface: surf.clone(),
                                stem: surf,
                                okuri: None,
                                reading: reading.clone(),
                                annotation: Some("[英訳]".to_string()),
                                dict_prior: 0.70,
                                freq_prior: 0.0,
                                is_explicit_okuri: false,
                                source: CandidateSource::EnglishDict,
                                kind: suzuri_skk::CandidateKind::EnglishAmbig,
                            },
                            total_score: sc,
                            neural_score: sc,
                            history: h,
                        });
                        rank_offset += 1;
                    }
                }
            }
        }

        // 4c. Emoji & Kaomoji auto-candidates (unobtrusive behind Japanese #1; promoted for
        //     dedicated trigger readings like `えもじ`/`かおもじ`/`ぴえん` and Abbrev shortcodes like `/fire`, `/shrug`).
        if self.config.enable_emoji_candidates
            && explicit_okuri.is_none()
            && !engine.dict.emoji.is_empty()
            && (abbrev || !romaji_broken)
        {
            let emoji_key = if abbrev {
                reading.to_ascii_lowercase()
            } else {
                reading.clone()
            };
            if let Some(entry) = engine.dict.emoji.lookup(&emoji_key) {
                let is_trigger = abbrev
                    || matches!(
                        reading.as_str(),
                        "えもじ" | "かおもじ" | "ぴえん" | "しょぼん" | "どげざ" | "きごう"
                    );
                let top_score = ranked
                    .iter()
                    .map(|r| r.total_score)
                    .fold(f32::NEG_INFINITY, f32::max);
                let base_top = if top_score.is_finite() { top_score } else { 0.0 };
                // For normal Japanese readings, place auto-emojis cleanly AFTER Top-3 homophones
                // so we never push #2/#3 real kanji/English homophones down, while keeping emojis on Page 1!
                let anchor_score = if abbrev {
                    if ranked.is_empty() { 4.0 } else { base_top + 0.5 }
                } else if is_trigger {
                    base_top - 0.10
                } else {
                    let mut scs: Vec<f32> = ranked.iter().map(|r| r.total_score).collect();
                    scs.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
                    let third = scs.get(2).copied().or_else(|| scs.last().copied()).unwrap_or(0.0);
                    third - 0.05
                };
                let hist_q = engine.history.prepare_query(&reading, &left_ctx, &[]);
                let max_em = if is_trigger { 12 } else { 2 };
                let max_km = if is_trigger { 12 } else { 1 };
                let mut rank_offset = 0usize;
                for item in entry.emojis.iter().take(max_em) {
                    if ranked.iter().any(|x| x.candidate.surface == item.symbol) {
                        continue;
                    }
                    let h = hist_q(&item.symbol);
                    let ann = if item.name.is_empty() {
                        "[絵文字]".to_string()
                    } else {
                        format!("[絵文字] {}", item.name)
                    };
                    let sc = anchor_score - 0.005 * (rank_offset as f32)
                        + engine.config.w_mru * h.mru_score
                        + engine.config.w_correction * h.correction_delta;
                    ranked.push(RankedCandidate {
                        candidate: suzuri_skk::Candidate {
                            surface: item.symbol.clone(),
                            stem: item.symbol.clone(),
                            okuri: None,
                            reading: reading.clone(),
                            annotation: Some(ann),
                            dict_prior: 0.60,
                            freq_prior: 0.0,
                            is_explicit_okuri: false,
                            source: CandidateSource::DomainDict,
                            kind: suzuri_skk::CandidateKind::Word,
                        },
                        total_score: sc,
                        neural_score: sc,
                        history: h,
                    });
                    rank_offset += 1;
                }
                for km in entry.kaomoji.iter().take(max_km) {
                    if ranked.iter().any(|x| x.candidate.surface == *km) {
                        continue;
                    }
                    let h = hist_q(km);
                    let sc = anchor_score - 0.005 * (rank_offset as f32)
                        + engine.config.w_mru * h.mru_score
                        + engine.config.w_correction * h.correction_delta;
                    ranked.push(RankedCandidate {
                        candidate: suzuri_skk::Candidate {
                            surface: km.clone(),
                            stem: km.clone(),
                            okuri: None,
                            reading: reading.clone(),
                            annotation: Some("[顔文字]".to_string()),
                            dict_prior: 0.55,
                            freq_prior: 0.0,
                            is_explicit_okuri: false,
                            source: CandidateSource::DomainDict,
                            kind: suzuri_skk::CandidateKind::Word,
                        },
                        total_score: sc,
                        neural_score: sc,
                        history: h,
                    });
                    rank_offset += 1;
                }
            }
        }

        // 5. Dynamic date/time candidates (#10: `きょう`, `あした`, `いま`, `にちじ`, etc.)
        if self.config.enable_dynamic_date && !abbrev && explicit_okuri.is_none() {
            for dc in dynamic_date_candidates(&reading) {
                if !ranked.iter().any(|x| x.candidate.surface == dc.candidate.surface) {
                    ranked.push(dc);
                }
            }
        }

        // Re-sort combined pool by `total_score` descending
        ranked.sort_by(|a, b| {
            b.total_score
                .partial_cmp(&a.total_score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        if ranked.is_empty() {
            self.enter_recursive_registration(reading);
            return self.zero_candidate_response();
        }

        let top_pred = ranked.first().map(|r| r.candidate.surface.clone());
        let seg_reading = if romaji_broken && !raw_ascii.is_empty() {
            raw_ascii.to_ascii_lowercase()
        } else {
            reading.clone()
        };
        let seg = ConvertSegmentState {
            reading: seg_reading,
            candidates: ranked,
            selected: 0,
            top_predicted: top_pred,
        };
        self.phase = Phase::Converting {
            segments: vec![seg],
            active_seg: 0,
            explicit_okuri,
            orig_reading: reading,
            orig_raw_ascii: raw_ascii,
            orig_abbrev: abbrev,
            left_context: left_ctx,
        };
        self.build_response(true, String::new(), 0)
    }

    fn skk_handle_converting(
        &mut self,
        engine: &mut SuzuriSkkEngine,
        user_dict: Option<&mut UserDictStore>,
        ev: &KeyEvent,
    ) -> ImeResponse {
        let page_size = self.effective_page_size();

        // #7 Purge current candidate from user dictionary (KeyMap customizable, default `X`)
        if self.keymap.matches(Action::PurgeWord, ev) {
            return self.purge_current_candidate(engine, user_dict);
        }

        // Switch current `▼` conversion to Japanese -> English translations (`Ctrl+e`)
        if self.keymap.matches(Action::JaToEnConvert, ev) {
            return self.skk_trigger_ja_to_en(engine, ev.surrounding_left.as_deref());
        }

        // Switch current `▼` conversion to Emoji & Kaomoji picker (`Ctrl+Shift+E`)
        if self.keymap.matches(Action::EmojiConvert, ev) {
            return self.skk_trigger_emoji_convert(engine, ev.surrounding_left.as_deref());
        }

        // Recursive user dictionary registration (KeyMap customizable, default `Ctrl-r`)
        if self.keymap.matches(Action::RegisterWord, ev) && !self.is_nested {
            let reading = match &self.phase {
                Phase::Converting { orig_reading, .. } => orig_reading.clone(),
                _ => String::new(),
            };
            if !reading.is_empty() {
                self.enter_recursive_registration(reading);
                return self.build_response(true, String::new(), 0);
            }
        }

        // Cancel conversion back to `▽` composing (KeyMap customizable + Backspace)
        if self.keymap.matches(Action::Cancel, ev) || ev.sym == keysym::BACKSPACE {
            self.cancel_converting_to_composing();
            return self.cancelled_response();
        }

        // Commit on Enter or Ctrl-j (KeyMap customizable)
        if self.keymap.matches(Action::Commit, ev) {
            let (commit, committed_candidate) = self.commit_converting(engine);
            let handled = !(ev.sym == keysym::RETURN && self.config.enter_sends_newline);
            let mut resp = self.build_response(handled, commit, 0);
            resp.committed_candidate = committed_candidate;
            return resp;
        }

        // Next candidate (KeyMap customizable)
        if self.keymap.matches(Action::NextCandidate, ev) {
            let mut enter_register = None;
            let allow_reg = self.config.space_cycles_to_register && !self.is_nested;
            if let Phase::Converting {
                segments,
                active_seg,
                orig_reading,
                ..
            } = &mut self.phase
            {
                if let Some(seg) = segments.get_mut(*active_seg) {
                    if seg.selected + 1 < seg.candidates.len() {
                        seg.selected += 1;
                    } else if allow_reg {
                        enter_register = Some(orig_reading.clone());
                    } else {
                        seg.selected = 0;
                    }
                }
            }
            if let Some(reading) = enter_register {
                self.enter_recursive_registration(reading);
            }
            return self.build_response(true, String::new(), 0);
        }

        // Previous candidate (KeyMap customizable)
        if self.keymap.matches(Action::PrevCandidate, ev) {
            let mut should_cancel = false;
            if let Phase::Converting {
                segments,
                active_seg,
                ..
            } = &mut self.phase
            {
                if let Some(seg) = segments.get_mut(*active_seg) {
                    if seg.selected > 0 {
                        seg.selected -= 1;
                    } else {
                        should_cancel = true;
                    }
                }
            }
            if should_cancel {
                self.cancel_converting_to_composing();
            }
            return self.build_response(true, String::new(), 0);
        }

        // Page Down / Page Up (KeyMap customizable)
        if self.keymap.matches(Action::NextPage, ev) || self.keymap.matches(Action::PrevPage, ev) {
            let next_p = self.keymap.matches(Action::NextPage, ev);
            if let Phase::Converting {
                segments,
                active_seg,
                ..
            } = &mut self.phase
            {
                if let Some(seg) = segments.get_mut(*active_seg) {
                    if next_p {
                        seg.selected =
                            (seg.selected + page_size).min(seg.candidates.len().saturating_sub(1));
                    } else {
                        seg.selected = seg.selected.saturating_sub(page_size);
                    }
                }
            }
            return self.build_response(true, String::new(), 0);
        }

        // #8 Configurable candidate selection keys (`1..9` OR home-row `a s d f j k l`)
        if !ev.ctrl && !ev.shift {
            if let Some(ch) = ev.unicode {
                if let Some(idx) = self.parse_select_key(ch) {
                    return self.select_candidate_on_page(engine, idx);
                }
            }
        }

        // SKK auto-commit on next printable key (configurable)
        if !ev.ctrl && self.config.skk_auto_commit {
            if let Some(ch) = ev.unicode {
                if !ch.is_control() {
                    let (committed, committed_candidate) = self.commit_converting(engine);
                    let mut next_ev = ev.clone();
                    next_ev.surrounding_left = Some(self.rolling_left.clone());
                    let mut resp = self.skk_handle_idle(&next_ev);
                    let mut combined = committed;
                    combined.push_str(&resp.commit);
                    resp.commit = combined;
                    resp.committed_candidate = committed_candidate;
                    resp.handled = true;
                    return resp;
                }
            }
        }

        self.build_response(true, String::new(), 0)
    }

    // -------------------------------------------------------------------------
    // Mode 2: Standard Japanese IME (`Standard`)
    // -------------------------------------------------------------------------

    fn handle_standard(
        &mut self,
        engine: &mut SuzuriSkkEngine,
        user_dict: Option<&mut UserDictStore>,
        ev: &KeyEvent,
    ) -> ImeResponse {
        match self.phase {
            Phase::Idle => self.std_handle_idle(ev),
            Phase::Composing { .. } => self.std_handle_composing(engine, ev),
            Phase::Converting { .. } => self.std_handle_converting(engine, user_dict, ev),
            Phase::Registering { .. } => self.build_response(false, String::new(), 0),
        }
    }

    fn std_handle_idle(&mut self, ev: &KeyEvent) -> ImeResponse {
        if ev.ctrl {
            return self.build_response(false, String::new(), 0);
        }
        match ev.sym {
            keysym::BACKSPACE => {
                self.rolling_left.pop();
                self.last_commit = None;
                return self.build_response(false, String::new(), 0);
            }
            keysym::RETURN => {
                self.rolling_left.clear();
                self.last_commit = None;
                return self.build_response(false, String::new(), 0);
            }
            keysym::LEFT | keysym::RIGHT | keysym::UP | keysym::DOWN | keysym::HOME | keysym::END => {
                if ev.surrounding_left.as_deref().unwrap_or("").is_empty() {
                    self.rolling_left.clear();
                }
                self.last_commit = None;
                return self.build_response(false, String::new(), 0);
            }
            _ => {}
        }

        if self.config.enable_latin_mode_switch {
            if self.keymap.matches(Action::ModeFullwidthLatin, ev) {
                self.mode = InputMode::FullwidthLatin;
                return self.build_response(true, String::new(), 0);
            }
            if self.keymap.matches(Action::ModeLatin, ev) {
                self.mode = InputMode::Latin;
                return self.build_response(true, String::new(), 0);
            }
        }

        let Some(ch) = ev.unicode else {
            return self.build_response(false, String::new(), 0);
        };
        if ch.is_control() {
            return self.build_response(false, String::new(), 0);
        }

        if ch.is_ascii_alphabetic()
            || matches!(ch, ',' | '.' | '-' | '[' | ']' | '!' | '?' | '(' | ')' | '~')
        {
            let mut romaji = RomajiBuffer::new();
            let kana = romaji.push_char_with(&self.romaji_rules, ch.to_ascii_lowercase());
            let cursor_char = kana.chars().count();
            let mut raw_ascii = String::new();
            raw_ascii.push(ch);
            self.phase = Phase::Composing {
                kana,
                cursor_char,
                romaji,
                raw_ascii,
                explicit_camelcase: false,
                okuri_kana: None,
                okuri_romaji: RomajiBuffer::new(),
                abbrev: false,
                completion: None,
            };
            self.last_commit = None;
            return self.build_response(true, String::new(), 0);
        }

        self.append_rolling_left(&ch.to_string());
        self.last_commit = None;
        self.build_response(false, String::new(), 0)
    }

    fn std_handle_composing(&mut self, engine: &mut SuzuriSkkEngine, ev: &KeyEvent) -> ImeResponse {
        if self.keymap.matches(Action::Cancel, ev) {
            self.phase = Phase::Idle;
            return self.cancelled_response();
        }

        // #1 Function keys F6-F10 (KeyMap customizable)
        if let Some(fn_sym) = self.matched_fn_key(ev) {
            let out = self.commit_composing_with_fn_key(fn_sym);
            return self.build_response(true, out, 0);
        }

        // #6 Opt-in Dynamic Completion (KeyMap customizable)
        if self.config.enable_dynamic_completion && self.keymap.matches(Action::DynamicComplete, ev) {
            let mut completed = false;
            if let Phase::Composing {
                kana,
                cursor_char,
                romaji,
                completion,
                ..
            } = &mut self.phase
            {
                if let Some((comp_reading, _)) = completion.take() {
                    romaji.clear();
                    *kana = comp_reading;
                    *cursor_char = kana.chars().count();
                    completed = true;
                }
            }
            if completed {
                self.refresh_completion(engine);
                return self.build_response(true, String::new(), 0);
            }
        }

        // #3 Mid-string cursor movement in Standard `Composing`
        if self.handle_composing_cursor_keys(ev) {
            return self.build_response(true, String::new(), 0);
        }

        // Enter commits composing kana directly (KeyMap customizable)
        if self.keymap.matches(Action::Commit, ev) {
            let commit = self.extract_and_clear_composing_for_raw_commit();
            self.append_rolling_left(&commit);
            return self.build_response(true, commit, 0);
        }

        // Backspace / Delete
        if ev.sym == keysym::BACKSPACE || ev.sym == keysym::DELETE {
            self.handle_composing_erase(ev.sym == keysym::DELETE);
            self.refresh_completion(engine);
            return self.build_response(true, String::new(), 0);
        }

        // Space / Henkan -> Segment + Convert (KeyMap customizable)
        if self.keymap.matches(Action::Convert, ev) {
            let (reading, raw_ascii) = match &mut self.phase {
                Phase::Composing {
                    kana,
                    cursor_char,
                    romaji,
                    raw_ascii,
                    ..
                } => {
                    let fl = romaji.flush_all();
                    if !fl.is_empty() {
                        insert_at_char(kana, *cursor_char, &fl);
                        *cursor_char += fl.chars().count();
                    }
                    (kana.clone(), raw_ascii.clone())
                }
                _ => (String::new(), String::new()),
            };
            if reading.is_empty() {
                self.phase = Phase::Idle;
                return self.build_response(true, " ".to_string(), 0);
            }
            return self.std_trigger_convert(
                engine,
                &reading,
                &raw_ascii,
                ev.surrounding_left.as_deref(),
            );
        }

        // Printable input continues composing at cursor
        if !ev.ctrl {
            if let Some(ch) = ev.unicode {
                if !ch.is_control() {
                    let rules = &self.romaji_rules;
                    if let Phase::Composing {
                        kana,
                        cursor_char,
                        romaji,
                        raw_ascii,
                        ..
                    } = &mut self.phase
                    {
                        raw_ascii.push(ch);
                        if ch.is_ascii_alphabetic()
                            || matches!(
                                ch,
                                ',' | '.' | '-' | '[' | ']' | '\'' | '!' | '?' | '(' | ')' | '~' | '/'
                            )
                        {
                            let emitted = romaji.push_char_with(&rules, ch.to_ascii_lowercase());
                            if !emitted.is_empty() {
                                insert_at_char(kana, *cursor_char, &emitted);
                                *cursor_char += emitted.chars().count();
                            }
                        } else {
                            let fl = romaji.flush_for_convert();
                            romaji.clear();
                            if !fl.is_empty() {
                                insert_at_char(kana, *cursor_char, &fl);
                                *cursor_char += fl.chars().count();
                            }
                            insert_at_char(kana, *cursor_char, &ch.to_string());
                            *cursor_char += 1;
                        }
                    }
                    self.refresh_completion(engine);
                    return self.build_response(true, String::new(), 0);
                }
            }
        }

        self.build_response(true, String::new(), 0)
    }

    fn std_trigger_convert(
        &mut self,
        engine: &SuzuriSkkEngine,
        reading: &str,
        raw_ascii: &str,
        surrounding_left: Option<&str>,
    ) -> ImeResponse {
        let base_left = self.effective_left_context(surrounding_left);
        let seg_readings = segment_reading(engine, reading);
        let segments = self.convert_all_segments(engine, &base_left, &seg_readings);
        self.phase = Phase::Converting {
            segments,
            active_seg: 0,
            explicit_okuri: None,
            orig_reading: reading.to_string(),
            orig_raw_ascii: raw_ascii.to_string(),
            orig_abbrev: false,
            left_context: base_left,
        };
        self.build_response(true, String::new(), 0)
    }

    fn convert_all_segments(
        &self,
        engine: &SuzuriSkkEngine,
        base_left: &str,
        seg_readings: &[String],
    ) -> Vec<ConvertSegmentState> {
        let mut out = Vec::with_capacity(seg_readings.len());
        let mut running_left = base_left.to_string();
        for r in seg_readings {
            let mut cands = Vec::new();
            if self.config.enable_dynamic_numeric {
                for nc in dynamic_numeric_candidates(engine, &running_left, r) {
                    cands.push(nc);
                }
            }
            for sc in convert_segment(engine, &running_left, r) {
                if !cands.iter().any(|x| x.candidate.surface == sc.candidate.surface) {
                    cands.push(sc);
                }
            }
            if self.config.enable_dynamic_date {
                for dc in dynamic_date_candidates(r) {
                    if !cands.iter().any(|x| x.candidate.surface == dc.candidate.surface) {
                        cands.push(dc);
                    }
                }
            }
            let top = cands.first().map(|c| c.candidate.surface.clone());
            if let Some(ref surf) = top {
                running_left.push_str(surf);
            }
            out.push(ConvertSegmentState {
                reading: r.clone(),
                candidates: cands,
                selected: 0,
                top_predicted: top,
            });
        }
        out
    }

    /// #5 Re-rank all segments AFTER `changed_idx` using the newly selected left context!
    fn rerank_trailing_segments(&mut self, engine: &SuzuriSkkEngine, changed_idx: usize) {
        let (base_left, trailing_readings, prefix_surfaces) = match &self.phase {
            Phase::Converting {
                segments,
                left_context,
                ..
            } => {
                if changed_idx + 1 >= segments.len() {
                    return;
                }
                let prefix: String = segments[..=changed_idx]
                    .iter()
                    .filter_map(|s| s.candidates.get(s.selected))
                    .map(|c| c.candidate.surface.as_str())
                    .collect();
                let tail: Vec<String> = segments[changed_idx + 1..]
                    .iter()
                    .map(|s| s.reading.clone())
                    .collect();
                (left_context.clone(), tail, prefix)
            }
            _ => return,
        };

        let mut running_left = base_left;
        running_left.push_str(&prefix_surfaces);
        let rebuilt_tail = self.convert_all_segments(engine, &running_left, &trailing_readings);
        if let Phase::Converting { segments, .. } = &mut self.phase {
            segments.truncate(changed_idx + 1);
            segments.extend(rebuilt_tail);
        }
    }

    fn std_handle_converting(
        &mut self,
        engine: &mut SuzuriSkkEngine,
        user_dict: Option<&mut UserDictStore>,
        ev: &KeyEvent,
    ) -> ImeResponse {
        let page_size = self.effective_page_size();

        // #7 Purge current candidate from user dict (KeyMap customizable)
        if self.keymap.matches(Action::PurgeWord, ev) {
            return self.purge_current_candidate(engine, user_dict);
        }

        // Recursive user dictionary registration (KeyMap customizable)
        if self.keymap.matches(Action::RegisterWord, ev) && !self.is_nested {
            let reading = match &self.phase {
                Phase::Converting {
                    segments,
                    active_seg,
                    ..
                } => segments
                    .get(*active_seg)
                    .map(|s| s.reading.clone())
                    .unwrap_or_default(),
                _ => String::new(),
            };
            if !reading.is_empty() {
                self.enter_recursive_registration(reading);
                return self.build_response(true, String::new(), 0);
            }
        }

        // Cancel back to raw composing hiragana
        if self.keymap.matches(Action::Cancel, ev) || ev.sym == keysym::BACKSPACE {
            self.cancel_converting_to_composing();
            return self.cancelled_response();
        }

        // Commit all segments
        if self.keymap.matches(Action::Commit, ev) {
            let (commit, committed_candidate) = self.commit_converting(engine);
            let handled = !(ev.sym == keysym::RETURN && self.config.enter_sends_newline);
            let mut resp = self.build_response(handled, commit, 0);
            resp.committed_candidate = committed_candidate;
            return resp;
        }

        // Shrink / grow active segment boundary (KeyMap customizable)
        if self.keymap.matches(Action::ShrinkSegment, ev)
            || self.keymap.matches(Action::GrowSegment, ev)
        {
            self.std_resize_active_segment(engine, self.keymap.matches(Action::GrowSegment, ev));
            return self.build_response(true, String::new(), 0);
        }

        // Switch active segment (KeyMap customizable)
        if self.keymap.matches(Action::PrevSegment, ev)
            || self.keymap.matches(Action::NextSegment, ev)
        {
            let go_left = self.keymap.matches(Action::PrevSegment, ev);
            if let Phase::Converting {
                segments,
                active_seg,
                ..
            } = &mut self.phase
            {
                if go_left {
                    *active_seg = active_seg.saturating_sub(1);
                } else if *active_seg + 1 < segments.len() {
                    *active_seg += 1;
                }
            }
            return self.build_response(true, String::new(), 0);
        }

        // Next / Previous candidate for active segment (+ #5 real-time trailing re-rank!)
        if self.keymap.matches(Action::NextCandidate, ev) {
            let mut changed = None;
            if let Phase::Converting {
                segments,
                active_seg,
                ..
            } = &mut self.phase
            {
                if let Some(seg) = segments.get_mut(*active_seg) {
                    if !seg.candidates.is_empty() {
                        seg.selected = (seg.selected + 1) % seg.candidates.len();
                        changed = Some(*active_seg);
                    }
                }
            }
            if let Some(idx) = changed {
                self.rerank_trailing_segments(engine, idx);
            }
            return self.build_response(true, String::new(), 0);
        }

        if self.keymap.matches(Action::PrevCandidate, ev) {
            let mut changed = None;
            if let Phase::Converting {
                segments,
                active_seg,
                ..
            } = &mut self.phase
            {
                if let Some(seg) = segments.get_mut(*active_seg) {
                    if !seg.candidates.is_empty() {
                        seg.selected = if seg.selected == 0 {
                            seg.candidates.len() - 1
                        } else {
                            seg.selected - 1
                        };
                        changed = Some(*active_seg);
                    }
                }
            }
            if let Some(idx) = changed {
                self.rerank_trailing_segments(engine, idx);
            }
            return self.build_response(true, String::new(), 0);
        }

        if self.keymap.matches(Action::NextPage, ev) || self.keymap.matches(Action::PrevPage, ev) {
            let next_p = self.keymap.matches(Action::NextPage, ev);
            let mut changed = None;
            if let Phase::Converting {
                segments,
                active_seg,
                ..
            } = &mut self.phase
            {
                if let Some(seg) = segments.get_mut(*active_seg) {
                    if next_p {
                        seg.selected =
                            (seg.selected + page_size).min(seg.candidates.len().saturating_sub(1));
                    } else {
                        seg.selected = seg.selected.saturating_sub(page_size);
                    }
                    changed = Some(*active_seg);
                }
            }
            if let Some(idx) = changed {
                self.rerank_trailing_segments(engine, idx);
            }
            return self.build_response(true, String::new(), 0);
        }

        // #8 Configurable candidate selection keys
        if !ev.ctrl && !ev.shift {
            if let Some(ch) = ev.unicode {
                if let Some(idx) = self.parse_select_key(ch) {
                    return self.select_candidate_on_page(engine, idx);
                }
            }
        }

        // Any other typing key commits current conversion and starts next composing!
        if !ev.ctrl {
            if let Some(ch) = ev.unicode {
                if !ch.is_control() {
                    let (committed, committed_candidate) = self.commit_converting(engine);
                    let mut next_ev = ev.clone();
                    next_ev.surrounding_left = Some(self.rolling_left.clone());
                    let mut resp = self.std_handle_idle(&next_ev);
                    let mut combined = committed;
                    combined.push_str(&resp.commit);
                    resp.commit = combined;
                    resp.committed_candidate = committed_candidate;
                    resp.handled = true;
                    return resp;
                }
            }
        }

        self.build_response(true, String::new(), 0)
    }

    fn std_resize_active_segment(&mut self, engine: &SuzuriSkkEngine, grow: bool) {
        let (new_readings, active_idx, base_left) = match &self.phase {
            Phase::Converting {
                segments,
                active_seg,
                left_context,
                ..
            } => {
                let idx = *active_seg;
                let mut cur_r: Vec<String> = segments.iter().map(|s| s.reading.clone()).collect();
                if idx >= cur_r.len() {
                    return;
                }
                if grow {
                    if idx + 1 >= cur_r.len() {
                        return;
                    }
                    let rest: String = cur_r[idx + 1..].concat();
                    let mut rest_chars = rest.chars();
                    let Some(first_ch) = rest_chars.next() else {
                        return;
                    };
                    let rem: String = rest_chars.collect();
                    cur_r[idx].push(first_ch);
                    cur_r.truncate(idx + 1);
                    if !rem.is_empty() {
                        cur_r.extend(segment_reading(engine, &rem));
                    }
                } else {
                    let mut chars: Vec<char> = cur_r[idx].chars().collect();
                    if chars.len() <= 1 {
                        return;
                    }
                    let popped = chars.pop().unwrap();
                    cur_r[idx] = chars.into_iter().collect();
                    let mut rest = String::new();
                    rest.push(popped);
                    for s in &cur_r[idx + 1..] {
                        rest.push_str(s);
                    }
                    cur_r.truncate(idx + 1);
                    cur_r.extend(segment_reading(engine, &rest));
                }
                (cur_r, idx, left_context.clone())
            }
            _ => return,
        };

        let prefix_segs: Vec<ConvertSegmentState> = match &self.phase {
            Phase::Converting { segments, .. } => segments[..active_idx].to_vec(),
            _ => Vec::new(),
        };
        let mut running_left = base_left;
        for s in &prefix_segs {
            if let Some(c) = s.candidates.get(s.selected) {
                running_left.push_str(&c.candidate.surface);
            }
        }
        let mut rebuilt = prefix_segs;
        rebuilt.extend(self.convert_all_segments(engine, &running_left, &new_readings[active_idx..]));

        if let Phase::Converting {
            segments,
            active_seg,
            ..
        } = &mut self.phase
        {
            *segments = rebuilt;
            *active_seg = active_idx.min(segments.len().saturating_sub(1));
        }
    }

    // -------------------------------------------------------------------------
    // #7 Recursive Inline User Dictionary Registration & `X` Purge
    // -------------------------------------------------------------------------

    fn matched_fn_key(&self, ev: &KeyEvent) -> Option<u32> {
        if self.keymap.matches(Action::FnHiragana, ev) {
            Some(keysym::F6)
        } else if self.keymap.matches(Action::FnKatakana, ev) {
            Some(keysym::F7)
        } else if self.keymap.matches(Action::FnHalfwidthKata, ev) {
            Some(keysym::F8)
        } else if self.keymap.matches(Action::FnFullwidthAscii, ev) {
            Some(keysym::F9)
        } else if self.keymap.matches(Action::FnHalfwidthAscii, ev) {
            Some(keysym::F10)
        } else {
            None
        }
    }

    fn matches_any_alt_binding(&self, ev: &KeyEvent) -> bool {
        crate::keymap::ALL_ACTIONS
            .iter()
            .any(|&a| self.keymap.matches(a, ev))
    }

    fn enter_recursive_registration(&mut self, reading: String) {
        let mut nested = ImeSession::new(self.config.clone());
        nested.romaji_rules = self.romaji_rules.clone();
        nested.keymap = self.keymap.clone();
        nested.is_nested = true;
        self.phase = Phase::Registering {
            reading,
            committed: String::new(),
            nested: Box::new(nested),
        };
    }

    fn handle_registering(
        &mut self,
        engine: &mut SuzuriSkkEngine,
        user_dict: Option<&mut UserDictStore>,
        ev: &KeyEvent,
    ) -> ImeResponse {
        // Cancel whole registration if nested is idle on Esc / Ctrl-g
        let nested_idle = match &self.phase {
            Phase::Registering { nested, .. } => nested.is_idle(),
            _ => false,
        };
        if nested_idle && (ev.sym == keysym::ESCAPE || (ev.ctrl && ev.sym == 0x0067)) {
            self.phase = Phase::Idle;
            self.flash_aux = "辞書登録をキャンセルしました".to_string();
            return self.cancelled_response();
        }

        // Backspace when nested is idle deletes from committed registration text
        if nested_idle && ev.sym == keysym::BACKSPACE {
            if let Phase::Registering { committed, .. } = &mut self.phase {
                committed.pop();
            }
            return self.build_response(true, String::new(), 0);
        }

        // Enter when nested is idle finalizes and saves the user dictionary entry!
        if nested_idle && (ev.sym == keysym::RETURN || (ev.ctrl && ev.sym == 0x006a)) {
            let (reading, surface) = match std::mem::replace(&mut self.phase, Phase::Idle) {
                Phase::Registering {
                    reading, committed, ..
                } => (reading, committed.trim().to_string()),
                _ => return self.build_response(true, String::new(), 0),
            };
            if !reading.is_empty() && !surface.is_empty() {
                if let Some(store) = user_dict {
                    let _ = store.add_and_save(
                        &mut engine.dict,
                        &reading,
                        &surface,
                        Some("ユーザー登録"),
                    );
                } else {
                    engine
                        .dict
                        .add_user_word(&reading, &surface, Some("ユーザー登録"));
                }
                self.flash_aux = format!("辞書登録しました: {reading} → {surface}");
                self.append_rolling_left(&surface);
                return self.build_response(true, surface, 0);
            }
            return self.build_response(true, String::new(), 0);
        }

        // Otherwise delegate keystroke to the nested ImeSession (allows full kanji conversion!)
        if let Phase::Registering {
            committed, nested, ..
        } = &mut self.phase
        {
            let sub_resp = nested.handle_key(engine, None, ev);
            if !sub_resp.commit.is_empty() {
                committed.push_str(&sub_resp.commit);
            } else if !sub_resp.handled && !ev.ctrl {
                // Direct pass-through chars (e.g. Latin mode or symbols) go into committed buffer
                if let Some(ch) = ev.unicode {
                    if !ch.is_control() {
                        committed.push(ch);
                    }
                }
            }
            let mut resp = self.build_response(true, String::new(), 0);
            resp.selected_candidate = sub_resp.selected_candidate;
            resp.zero_candidate_conversion = sub_resp.zero_candidate_conversion;
            resp.cancelled = sub_resp.cancelled;
            return resp;
        }
        self.build_response(true, String::new(), 0)
    }

    fn purge_current_candidate(
        &mut self,
        engine: &mut SuzuriSkkEngine,
        user_dict: Option<&mut UserDictStore>,
    ) -> ImeResponse {
        let target = match &self.phase {
            Phase::Converting {
                segments,
                active_seg,
                ..
            } => segments.get(*active_seg).and_then(|seg| {
                seg.candidates.get(seg.selected).map(|c| {
                    (
                        seg.reading.clone(),
                        c.candidate.surface.clone(),
                        c.candidate.source == CandidateSource::UserDict,
                    )
                })
            }),
            _ => None,
        };
        let Some((reading, surface, is_user)) = target else {
            return self.build_response(true, String::new(), 0);
        };
        if !is_user {
            self.flash_aux = format!("「{surface}」はシステム辞書語のため削除できません");
            return self.build_response(true, String::new(), 0);
        }
        let removed = if let Some(store) = user_dict {
            store
                .remove_and_save(&mut engine.dict, &reading, &surface)
                .unwrap_or(false)
        } else {
            engine.dict.remove_user_word(&reading, &surface)
        };
        if removed {
            if let Phase::Converting {
                segments,
                active_seg,
                ..
            } = &mut self.phase
            {
                if let Some(seg) = segments.get_mut(*active_seg) {
                    seg.candidates.retain(|c| c.candidate.surface != surface);
                    if seg.selected >= seg.candidates.len() {
                        seg.selected = seg.candidates.len().saturating_sub(1);
                    }
                    if seg.candidates.is_empty() {
                        self.phase = Phase::Idle;
                    }
                }
            }
            self.flash_aux = format!("ユーザー辞書から削除しました: {reading} → {surface}");
        }
        self.build_response(true, String::new(), 0)
    }

    // -------------------------------------------------------------------------
    // Shared Composing / Cursor / Completion / Commit Helpers
    // -------------------------------------------------------------------------

    fn handle_composing_cursor_keys(&mut self, ev: &KeyEvent) -> bool {
        if ev.ctrl || ev.shift {
            return false;
        }
        if !matches!(
            ev.sym,
            keysym::LEFT | keysym::RIGHT | keysym::HOME | keysym::END
        ) {
            return false;
        }
        if let Phase::Composing {
            kana,
            cursor_char,
            romaji,
            okuri_kana,
            ..
        } = &mut self.phase
        {
            if okuri_kana.is_some() {
                return true;
            }
            // Flush pending romaji at cursor before moving cursor
            let fl = romaji.flush_for_convert();
            romaji.clear();
            if !fl.is_empty() {
                insert_at_char(kana, *cursor_char, &fl);
                *cursor_char += fl.chars().count();
            }
            let max_c = kana.chars().count();
            match ev.sym {
                keysym::LEFT => *cursor_char = cursor_char.saturating_sub(1),
                keysym::RIGHT => *cursor_char = (*cursor_char + 1).min(max_c),
                keysym::HOME => *cursor_char = 0,
                keysym::END => *cursor_char = max_c,
                _ => {}
            }
            return true;
        }
        false
    }

    /// Post-hoc retroactive conversion (`Action::RetroConvert`):
    /// Pulls trailing committed hiragana from surrounding text (or `rolling_left`),
    /// deletes it, enters `▽`, and triggers conversion immediately with clean left context.
    fn try_retro_convert(
        &mut self,
        engine: &SuzuriSkkEngine,
        surrounding_left: Option<&str>,
    ) -> Option<ImeResponse> {
        let flushed = self.direct_romaji.flush_for_convert();
        self.direct_romaji.clear();
        let src_left = match surrounding_left {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => self.rolling_left.clone(),
        };
        let mut combined = src_left.clone();
        combined.push_str(&flushed);

        let target = extract_retro_hiragana(&combined, engine)?;
        // How many characters of `target` are already committed in the application?
        let flushed_chars = flushed.chars().count();
        let target_chars = target.chars().count();
        let del_chars = target_chars.saturating_sub(flushed_chars);

        // Compute left context immediately before `target`
        let prefix_len = combined.len().saturating_sub(target.len());
        let ctx_before = combined[..prefix_len].to_string();
        self.rolling_left = tail_chars(&ctx_before, 80);
        self.sticky_armed = false;
        self.last_commit = None;

        self.phase = Phase::Composing {
            kana: target.clone(),
            cursor_char: target_chars,
            romaji: RomajiBuffer::new(),
            raw_ascii: String::new(),
            explicit_camelcase: false,
            okuri_kana: None,
            okuri_romaji: RomajiBuffer::new(),
            abbrev: false,
            completion: None,
        };
        let mut resp = self.skk_trigger_convert(engine, Some(&ctx_before));
        resp.delete_surrounding_chars = del_chars;
        if resp.aux_up.is_empty() {
            resp.aux_up = format!("後付け変換: {target}");
        }
        Some(resp)
    }

    /// Japanese reading -> English translation (`Action::JaToEnConvert`, default `Ctrl+e`):
    /// Works in both `▽` Composing and `▼` Converting, surfacing both Layer-K loanwords
    /// (`てくのろじー` -> `technology`) and Layer-M semantic equivalents (`ぎじゅつ` -> `technology|technique|...`).
    fn skk_trigger_ja_to_en(
        &mut self,
        engine: &SuzuriSkkEngine,
        surrounding_left: Option<&str>,
    ) -> ImeResponse {
        let (reading, raw_ascii, abbrev, left_ctx) = match &mut self.phase {
            Phase::Composing {
                kana,
                cursor_char,
                romaji,
                raw_ascii,
                abbrev,
                ..
            } => {
                if !*abbrev {
                    let fl = romaji.flush_for_convert();
                    if !fl.is_empty() {
                        insert_at_char(kana, *cursor_char, &fl);
                        *cursor_char += fl.chars().count();
                    }
                }
                let r = kana.clone();
                let ra = raw_ascii.clone();
                let ab = *abbrev;
                let lc = self.effective_left_context(surrounding_left);
                (r, ra, ab, lc)
            }
            Phase::Converting {
                orig_reading,
                orig_raw_ascii,
                orig_abbrev,
                left_context,
                ..
            } => (
                orig_reading.clone(),
                orig_raw_ascii.clone(),
                *orig_abbrev,
                left_context.clone(),
            ),
            _ => return self.build_response(false, String::new(), 0),
        };

        if reading.is_empty() {
            return self.build_response(true, String::new(), 0);
        }

        let words = engine.dict.ja_en.lookup_all(&reading);
        if words.is_empty() {
            self.flash_aux = format!("和英候補なし: {reading}");
            return self.zero_candidate_response();
        }

        let hist_q = engine.history.prepare_query(&reading, &left_ctx, &[]);
        let mut ranked: Vec<RankedCandidate> = Vec::new();
        let mut idx = 0usize;
        for en in words {
            let mut forms: Vec<String> = vec![en.to_string()];
            if let Some(first) = en.chars().next() {
                if first.is_ascii_lowercase() {
                    let mut cap = String::with_capacity(en.len());
                    cap.push(first.to_ascii_uppercase());
                    cap.push_str(&en[first.len_utf8()..]);
                    forms.push(cap);
                }
            }
            for surf in forms {
                if ranked.iter().any(|x| x.candidate.surface == surf) {
                    continue;
                }
                let h = hist_q(&surf);
                let sc = 10.0 - 0.25 * (idx as f32)
                    + engine.config.w_mru * h.mru_score
                    + engine.config.w_correction * h.correction_delta;
                ranked.push(RankedCandidate {
                    candidate: suzuri_skk::Candidate {
                        surface: surf.clone(),
                        stem: surf,
                        okuri: None,
                        reading: reading.clone(),
                        annotation: Some("[和英]".to_string()),
                        dict_prior: 0.90,
                        freq_prior: 0.0,
                        is_explicit_okuri: false,
                        source: CandidateSource::EnglishDict,
                        kind: suzuri_skk::CandidateKind::EnglishAmbig,
                    },
                    total_score: sc,
                    neural_score: sc,
                    history: h,
                });
                idx += 1;
            }
        }
        drop(hist_q);
        ranked.sort_by(|a, b| {
            b.total_score
                .partial_cmp(&a.total_score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let top_pred = ranked.first().map(|r| r.candidate.surface.clone());
        let seg = ConvertSegmentState {
            reading: reading.clone(),
            candidates: ranked,
            selected: 0,
            top_predicted: top_pred,
        };
        self.phase = Phase::Converting {
            segments: vec![seg],
            active_seg: 0,
            explicit_okuri: None,
            orig_reading: reading.clone(),
            orig_raw_ascii: raw_ascii,
            orig_abbrev: abbrev,
            left_context: left_ctx,
        };
        self.flash_aux = format!("和英変換: {reading}");
        self.build_response(true, String::new(), 0)
    }

    /// Dedicated Emoji & Kaomoji picker (`Action::EmojiConvert`, default `Ctrl+Shift+E`):
    /// Works in both `▽` Composing and `▼` Converting on Japanese readings (`えがお`, `ねこ`,
    /// `ありがとう`, `かおもじ`) AND English shortcodes (`fire`, `rocket`, `smile`, `shrug`).
    fn skk_trigger_emoji_convert(
        &mut self,
        engine: &SuzuriSkkEngine,
        surrounding_left: Option<&str>,
    ) -> ImeResponse {
        let (reading, raw_ascii, abbrev, left_ctx) = match &mut self.phase {
            Phase::Composing {
                kana,
                cursor_char,
                romaji,
                raw_ascii,
                abbrev,
                ..
            } => {
                if !*abbrev {
                    let fl = romaji.flush_for_convert();
                    if !fl.is_empty() {
                        insert_at_char(kana, *cursor_char, &fl);
                        *cursor_char += fl.chars().count();
                    }
                }
                (
                    kana.clone(),
                    raw_ascii.clone(),
                    *abbrev,
                    self.effective_left_context(surrounding_left),
                )
            }
            Phase::Converting {
                orig_reading,
                orig_raw_ascii,
                orig_abbrev,
                left_context,
                ..
            } => (
                orig_reading.clone(),
                orig_raw_ascii.clone(),
                *orig_abbrev,
                left_context.clone(),
            ),
            _ => return self.build_response(false, String::new(), 0),
        };

        let raw_lc = raw_ascii.to_ascii_lowercase();
        let mut matched_entries = Vec::new();
        if !reading.is_empty() {
            if let Some(e) = engine.dict.emoji.lookup(&reading) {
                matched_entries.push(e);
            }
        }
        if !raw_lc.is_empty() && raw_lc != reading {
            if let Some(e) = engine.dict.emoji.lookup(&raw_lc) {
                matched_entries.push(e);
            }
        }
        // Prefix fallback if exact match yielded no entry
        if matched_entries.is_empty() {
            if !reading.is_empty() && reading.chars().all(suzuri_skk::dict::is_hiragana) {
                matched_entries.extend(engine.dict.emoji.lookup_prefix(&reading, 5));
            }
            if matched_entries.is_empty() && raw_lc.len() >= 2 {
                matched_entries.extend(engine.dict.emoji.lookup_prefix(&raw_lc, 5));
            }
        }

        let query_label = if !reading.is_empty() && reading.chars().all(suzuri_skk::dict::is_hiragana) {
            reading.clone()
        } else if !raw_lc.is_empty() {
            raw_lc.clone()
        } else {
            reading.clone()
        };

        if matched_entries.is_empty() {
            self.flash_aux = format!("絵文字・顔文字候補なし: {query_label}");
            return self.zero_candidate_response();
        }

        let hist_q = engine.history.prepare_query(&query_label, &left_ctx, &[]);
        let mut ranked: Vec<RankedCandidate> = Vec::new();
        let mut all_emojis: Vec<&suzuri_skk::EmojiItem> = Vec::new();
        let mut all_kaomoji: Vec<&String> = Vec::new();
        for entry in &matched_entries {
            for item in &entry.emojis {
                if !all_emojis.iter().any(|x| x.symbol == item.symbol) {
                    all_emojis.push(item);
                }
            }
            for km in &entry.kaomoji {
                if !all_kaomoji.iter().any(|x| *x == km) {
                    all_kaomoji.push(km);
                }
            }
        }
        // Page-1 friendly interleaving: when both emojis & kaomoji exist, show top 5 emojis
        // + top 4 kaomoji on Page 1, followed by the rest on Page 2+!
        let mut ordered: Vec<(String, String)> = Vec::new();
        let p1_em = if all_kaomoji.is_empty() { 27 } else { 5.min(all_emojis.len()) };
        let p1_km = if all_emojis.is_empty() { 27 } else { 4.min(all_kaomoji.len()) };
        for item in all_emojis.iter().take(p1_em) {
            let ann = if item.name.is_empty() {
                "[絵文字]".to_string()
            } else {
                format!("[絵文字] {}", item.name)
            };
            ordered.push((item.symbol.clone(), ann));
        }
        for km in all_kaomoji.iter().take(p1_km) {
            ordered.push(((*km).clone(), "[顔文字]".to_string()));
        }
        for item in all_emojis.iter().skip(p1_em).take(22) {
            let ann = if item.name.is_empty() {
                "[絵文字]".to_string()
            } else {
                format!("[絵文字] {}", item.name)
            };
            ordered.push((item.symbol.clone(), ann));
        }
        for km in all_kaomoji.iter().skip(p1_km).take(14) {
            ordered.push(((*km).clone(), "[顔文字]".to_string()));
        }
        for (idx, (surf, ann)) in ordered.into_iter().enumerate() {
            if ranked.iter().any(|x| x.candidate.surface == surf) {
                continue;
            }
            let h = hist_q(&surf);
            let sc = 10.0 - 0.15 * (idx as f32)
                + engine.config.w_mru * h.mru_score
                + engine.config.w_correction * h.correction_delta;
            ranked.push(RankedCandidate {
                candidate: suzuri_skk::Candidate {
                    surface: surf.clone(),
                    stem: surf,
                    okuri: None,
                    reading: query_label.clone(),
                    annotation: Some(ann),
                    dict_prior: 0.90,
                    freq_prior: 0.0,
                    is_explicit_okuri: false,
                    source: CandidateSource::DomainDict,
                    kind: suzuri_skk::CandidateKind::Word,
                },
                total_score: sc,
                neural_score: sc,
                history: h,
            });
        }
        drop(hist_q);
        ranked.sort_by(|a, b| {
            b.total_score
                .partial_cmp(&a.total_score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let top_pred = ranked.first().map(|r| r.candidate.surface.clone());
        let seg = ConvertSegmentState {
            reading: query_label.clone(),
            candidates: ranked,
            selected: 0,
            top_predicted: top_pred,
        };
        self.phase = Phase::Converting {
            segments: vec![seg],
            active_seg: 0,
            explicit_okuri: None,
            orig_reading: reading,
            orig_raw_ascii: raw_ascii,
            orig_abbrev: abbrev,
            left_context: left_ctx,
        };
        self.flash_aux = format!("絵文字・顔文字: {query_label}");
        self.build_response(true, String::new(), 0)
    }

    fn handle_composing_erase(&mut self, is_delete: bool) {
        let mut should_idle = false;
        let rules = &self.romaji_rules;
        let is_skk_bilingual =
            self.config.style == InputStyle::SkkHybrid && self.config.enable_bilingual_shift;
        if let Phase::Composing {
            kana,
            cursor_char,
            romaji,
            raw_ascii,
            explicit_camelcase,
            okuri_kana,
            okuri_romaji,
            abbrev,
            ..
        } = &mut self.phase
        {
            if !is_delete
                && is_skk_bilingual
                && !*abbrev
                && okuri_kana.is_none()
                && (romaji.had_dropped_alpha() || *explicit_camelcase)
            {
                // Replay romaji cleanly from `raw_ascii` after popping 1 char so
                // `▽vs` -> BS -> `▽v` cleanly resets `had_dropped_alpha`!
                raw_ascii.pop();
                if raw_ascii.is_empty() {
                    should_idle = true;
                } else {
                    *explicit_camelcase = raw_ascii.chars().skip(1).any(|c| c.is_ascii_uppercase());
                    let mut new_romaji = RomajiBuffer::new();
                    let mut new_kana = String::new();
                    for c in raw_ascii.chars() {
                        if c.is_ascii_digit() {
                            new_kana.push_str(&new_romaji.flush_all());
                            new_kana.push(c);
                        } else {
                            new_kana.push_str(
                                &new_romaji.push_char_with(&rules, c.to_ascii_lowercase()),
                            );
                        }
                    }
                    *kana = new_kana;
                    *romaji = new_romaji;
                    *cursor_char = kana.chars().count();
                }
            } else if is_delete {
                if romaji.is_empty() && okuri_kana.is_none() {
                    if *cursor_char < kana.chars().count() {
                        remove_at_char(kana, *cursor_char);
                    }
                }
            } else if okuri_romaji.pop_char() {
                // popped pending okuri romaji
            } else if let Some(ok) = okuri_kana {
                if ok.pop().is_none() {
                    *okuri_kana = None;
                }
            } else if romaji.pop_char() {
                raw_ascii.pop();
            } else if *cursor_char > 0 {
                *cursor_char -= 1;
                remove_at_char(kana, *cursor_char);
                raw_ascii.pop();
            } else if kana.is_empty() {
                should_idle = true;
            }
            if kana.is_empty() && romaji.is_empty() && okuri_kana.is_none() && raw_ascii.is_empty() {
                should_idle = true;
            }
        }
        if should_idle {
            self.phase = Phase::Idle;
        }
    }

    fn refresh_completion(&mut self, engine: &SuzuriSkkEngine) {
        if !self.config.enable_dynamic_completion {
            return;
        }
        let bilingual_on = self.config.enable_bilingual_shift;
        let case_policy = self.config.bilingual_case_policy;
        if let Phase::Composing {
            kana,
            romaji,
            raw_ascii,
            okuri_kana,
            abbrev,
            completion,
            ..
        } = &mut self.phase
        {
            if okuri_kana.is_some() {
                *completion = None;
                return;
            }
            let broken = !*abbrev
                && (romaji.had_dropped_alpha() || is_romaji_broken(kana, romaji.pending()));
            if bilingual_on && broken && raw_ascii.len() >= 2 {
                *completion = english_prefix_completions(engine, raw_ascii, case_policy, 1)
                    .into_iter()
                    .next();
            } else if !romaji.is_empty() || kana.chars().count() < 2 {
                // While a consonant is pending (e.g. `▽typs` / `▽conf`), still offer English prefix completion!
                if bilingual_on && !*abbrev && raw_ascii.len() >= 3 {
                    *completion = english_prefix_completions(engine, raw_ascii, case_policy, 1)
                        .into_iter()
                        .next();
                } else {
                    *completion = None;
                }
            } else {
                let jp = engine.dict.prefix_completions(kana, 1).into_iter().next();
                if jp.is_some() {
                    *completion = jp;
                } else if bilingual_on && !*abbrev && raw_ascii.len() >= 3 {
                    *completion = english_prefix_completions(engine, raw_ascii, case_policy, 1)
                        .into_iter()
                        .next();
                } else {
                    *completion = None;
                }
            }
        }
    }

    fn commit_composing_with_fn_key(&mut self, sym: u32) -> String {
        let (kana_text, raw_ascii) = match &mut self.phase {
            Phase::Composing {
                kana,
                cursor_char,
                romaji,
                raw_ascii,
                okuri_kana,
                okuri_romaji,
                ..
            } => {
                let fl = romaji.flush_all();
                if !fl.is_empty() {
                    insert_at_char(kana, *cursor_char, &fl);
                    *cursor_char += fl.chars().count();
                }
                let mut k = kana.clone();
                if let Some(ok) = okuri_kana {
                    k.push_str(ok);
                    k.push_str(&okuri_romaji.flush_all());
                }
                (k, raw_ascii.clone())
            }
            _ => (String::new(), String::new()),
        };
        let out = match sym {
            keysym::F6 => kana_text,
            keysym::F7 => hira_to_kata(&kana_text),
            keysym::F8 => hira_to_halfwidth_kata(&kana_text),
            keysym::F9 => {
                if !raw_ascii.is_empty() {
                    ascii_to_fullwidth(&raw_ascii)
                } else {
                    ascii_to_fullwidth(&kana_text)
                }
            }
            keysym::F10 => {
                if !raw_ascii.is_empty() {
                    raw_ascii
                } else {
                    kana_text
                }
            }
            _ => kana_text,
        };
        self.phase = Phase::Idle;
        self.append_rolling_left(&out);
        out
    }

    fn cancel_converting_to_composing(&mut self) {
        if let Phase::Converting {
            orig_reading,
            orig_raw_ascii,
            orig_abbrev,
            explicit_okuri,
            ..
        } = &self.phase
        {
            let mut kana = orig_reading.clone();
            if let Some(ok) = explicit_okuri {
                kana.push_str(ok);
            }
            let c_len = kana.chars().count();
            self.phase = Phase::Composing {
                kana,
                cursor_char: c_len,
                romaji: RomajiBuffer::new(),
                raw_ascii: orig_raw_ascii.clone(),
                explicit_camelcase: false,
                okuri_kana: None,
                okuri_romaji: RomajiBuffer::new(),
                abbrev: *orig_abbrev,
                completion: None,
            };
        }
    }

    fn commit_converting(&mut self, engine: &mut SuzuriSkkEngine) -> (String, Option<usize>) {
        let phase = std::mem::replace(&mut self.phase, Phase::Idle);
        let Phase::Converting {
            segments,
            explicit_okuri,
            orig_reading,
            orig_raw_ascii,
            left_context,
            ..
        } = phase
        else {
            return (String::new(), None);
        };

        let mut committed = String::new();
        let mut running_left = left_context.clone();
        let mut history = Vec::new();
        let mut committed_candidate = None;
        for (i, seg) in segments.iter().enumerate() {
            if let Some(chosen) = seg.candidates.get(seg.selected) {
                committed_candidate = committed_candidate.max(Some(seg.selected));
                let surf = &chosen.candidate.surface;
                let ok = if i == 0 {
                    explicit_okuri.as_deref()
                } else {
                    None
                };
                if self.config.enable_history_learning {
                    history.extend(engine.commit(
                        &seg.reading,
                        ok,
                        &running_left,
                        surf,
                        seg.top_predicted.as_deref(),
                    ));
                }
                committed.push_str(surf);
                running_left.push_str(surf);
            }
        }
        if !committed.is_empty() && !self.is_nested {
            self.undo_recorded = true;
            self.last_commit = Some(LastCommitInfo {
                committed_surface: committed.clone(),
                reading: orig_reading,
                raw_ascii: orig_raw_ascii,
                explicit_okuri,
                history,
            });
        }
        self.append_rolling_left(&committed);
        (committed, committed_candidate)
    }

    fn extract_composing_text(&mut self) -> String {
        if let Phase::Composing {
            kana,
            cursor_char,
            romaji,
            ..
        } = &mut self.phase
        {
            let fl = romaji.flush_all();
            if !fl.is_empty() {
                insert_at_char(kana, *cursor_char, &fl);
                *cursor_char += fl.chars().count();
            }
            kana.clone()
        } else {
            String::new()
        }
    }

    fn extract_and_clear_composing_for_raw_commit(&mut self) -> String {
        let is_skk_bilingual =
            self.config.style == InputStyle::SkkHybrid && self.config.enable_bilingual_shift;
        let commit = if let Phase::Composing {
            kana,
            cursor_char,
            romaji,
            raw_ascii,
            explicit_camelcase,
            okuri_kana,
            okuri_romaji,
            abbrev,
            ..
        } = &mut self.phase
        {
            if *abbrev {
                kana.clone()
            } else if is_skk_bilingual
                && okuri_kana.is_none()
                && !raw_ascii.is_empty()
                && (romaji.had_dropped_alpha() || *explicit_camelcase)
            {
                raw_ascii.clone()
            } else {
                let fl = romaji.flush_all();
                if !fl.is_empty() {
                    insert_at_char(kana, *cursor_char, &fl);
                    *cursor_char += fl.chars().count();
                }
                let mut s = kana.clone();
                if let Some(ok) = okuri_kana {
                    s.push_str(ok);
                    s.push_str(&okuri_romaji.flush_all());
                }
                self.apply_kana_mode(&s)
            }
        } else {
            String::new()
        };
        self.phase = Phase::Idle;
        self.sticky_armed = false;
        commit
    }

    fn apply_kana_mode(&self, hira: &str) -> String {
        match self.mode {
            InputMode::Katakana => hira_to_kata(hira),
            _ => hira.to_string(),
        }
    }

    fn cancelled_response(&self) -> ImeResponse {
        let mut resp = self.build_response(true, String::new(), 0);
        resp.cancelled = true;
        resp
    }

    fn zero_candidate_response(&self) -> ImeResponse {
        let mut resp = self.build_response(true, String::new(), 0);
        resp.zero_candidate_conversion = true;
        resp
    }

    fn build_response(
        &self,
        handled: bool,
        commit: String,
        delete_surrounding_chars: usize,
    ) -> ImeResponse {
        let mut preedit = Vec::new();
        let mut candidates = Vec::new();
        let mut cand_cursor = 0usize;
        let mut total_candidates = 0usize;
        let mut aux_up = self.flash_aux.clone();
        let mut cursor_pos_override: Option<usize> = None;

        match &self.phase {
            Phase::Idle => {
                if !self.direct_romaji.is_empty() {
                    preedit.push(PreeditSpan {
                        text: self.direct_romaji.pending().to_string(),
                        style: PreeditStyle::Underline,
                    });
                } else if self.sticky_armed {
                    preedit.push(PreeditSpan {
                        text: "▽".to_string(),
                        style: PreeditStyle::Underline,
                    });
                }
            }
            Phase::Composing {
                kana,
                cursor_char,
                romaji,
                raw_ascii,
                explicit_camelcase,
                okuri_kana,
                okuri_romaji,
                abbrev,
                completion,
            } => {
                let mut text = String::new();
                if self.config.style == InputStyle::SkkHybrid && self.config.show_skk_markers {
                    text.push('▽');
                    if *abbrev {
                        text.push('/');
                    }
                } else if *abbrev {
                    text.push('/');
                }
                let show_bilingual_raw = self.config.style == InputStyle::SkkHybrid
                    && !*abbrev
                    && self.config.enable_bilingual_shift
                    && okuri_kana.is_none()
                    && !raw_ascii.is_empty()
                    && (romaji.had_dropped_alpha() || *explicit_camelcase);

                if show_bilingual_raw {
                    text.push_str(raw_ascii);
                    cursor_pos_override = Some(text.len());
                } else {
                    let prefix_byte_len = text.len();
                    let split_byte = char_to_byte_idx(kana, *cursor_char);
                    text.push_str(&kana[..split_byte]);
                    text.push_str(romaji.pending());
                    let cur_byte = prefix_byte_len + split_byte + romaji.pending().len();
                    text.push_str(&kana[split_byte..]);

                    if let Some(ok) = okuri_kana {
                        text.push('*');
                        text.push_str(ok);
                        text.push_str(okuri_romaji.pending());
                        cursor_pos_override = Some(text.len());
                    } else {
                        cursor_pos_override = Some(cur_byte);
                    }
                }

                preedit.push(PreeditSpan {
                    text,
                    style: PreeditStyle::Underline,
                });

                if let Some((comp_r, comp_s)) = completion {
                    if comp_r == comp_s {
                        aux_up = format!("Tab補完: {comp_s}");
                    } else if !show_bilingual_raw {
                        aux_up = format!("Tab補完: {comp_s} ({comp_r})");
                    }
                }
            }
            Phase::Converting {
                segments,
                active_seg,
                ..
            } => {
                for (i, seg) in segments.iter().enumerate() {
                    let surf = seg
                        .candidates
                        .get(seg.selected)
                        .map(|c| c.candidate.surface.as_str())
                        .unwrap_or(&seg.reading);
                    let text = if i == 0
                        && self.config.style == InputStyle::SkkHybrid
                        && self.config.show_skk_markers
                    {
                        format!("▼{surf}")
                    } else {
                        surf.to_string()
                    };
                    let style = if i == *active_seg {
                        PreeditStyle::Highlight
                    } else {
                        PreeditStyle::Underline
                    };
                    preedit.push(PreeditSpan { text, style });
                }

                if let Some(seg) = segments.get(*active_seg) {
                    let page_size = self.effective_page_size();
                    total_candidates = seg.candidates.len();
                    let page = seg.selected / page_size;
                    let start = page * page_size;
                    let end = (start + page_size).min(total_candidates);
                    cand_cursor = seg.selected - start;
                    for (offset, rc) in seg.candidates[start..end].iter().enumerate() {
                        let ann = if self.config.show_annotations {
                            rc.candidate.annotation.clone().unwrap_or_default()
                        } else {
                            String::new()
                        };
                        candidates.push(CandidateView {
                            surface: rc.candidate.surface.clone(),
                            annotation: ann,
                            label: self.label_for_index(offset),
                        });
                    }
                    if total_candidates > page_size {
                        let total_pages = (total_candidates + page_size - 1) / page_size;
                        aux_up = format!(
                            "[{}/{}] ({}/{})",
                            seg.selected + 1,
                            total_candidates,
                            page + 1,
                            total_pages
                        );
                    }
                }
            }
            Phase::Registering {
                reading,
                committed,
                nested,
            } => {
                let sub = nested.build_response(true, String::new(), 0);
                let sub_pre: String = sub.preedit.iter().map(|p| p.text.as_str()).collect();
                preedit.push(PreeditSpan {
                    text: format!("▼{reading}【{committed}{sub_pre}】"),
                    style: PreeditStyle::Highlight,
                });
                candidates = sub.candidates;
                cand_cursor = sub.cand_cursor;
                total_candidates = sub.total_candidates;
                aux_up = if sub.aux_up.is_empty() {
                    format!("辞書登録「{reading}」→ 日本語変換可・Enter で登録（Esc で中止）")
                } else {
                    format!("辞書登録「{reading}」 {0}", sub.aux_up)
                };
            }
        }

        let cursor_pos =
            cursor_pos_override.unwrap_or_else(|| preedit.iter().map(|p| p.text.len()).sum());
        ImeResponse {
            handled,
            commit,
            delete_surrounding_chars,
            preedit,
            cursor_pos,
            candidates,
            cand_cursor,
            total_candidates,
            mode_label: self.mode_label(),
            aux_up,
            selected_candidate: None,
            committed_candidate: None,
            zero_candidate_conversion: false,
            undo_commit: false,
            cancelled: false,
        }
    }
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

fn insert_at_char(s: &mut String, char_idx: usize, text: &str) {
    let b = char_to_byte_idx(s, char_idx);
    s.insert_str(b, text);
}

fn remove_at_char(s: &mut String, char_idx: usize) {
    let b = char_to_byte_idx(s, char_idx);
    if b < s.len() {
        s.remove(b);
    }
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        s.chars().skip(count - max_chars).collect()
    }
}

/// Extracts the trailing hiragana run to retroactively convert when the user forgot Shift.
/// Handles boundary particles cleanly: e.g. `今日はしゃしん` -> `"しゃしん"` (leaves `今日は` intact!),
/// `ここでとめっちゃた` -> `"とめっちゃた"` (leaves `ここで` intact!).
fn extract_retro_hiragana(left: &str, engine: &SuzuriSkkEngine) -> Option<String> {
    let mut rev_chars: Vec<char> = Vec::new();
    for ch in left.chars().rev() {
        if suzuri_skk::dict::is_hiragana(ch) && rev_chars.len() < 20 {
            rev_chars.push(ch);
        } else {
            break;
        }
    }
    if rev_chars.is_empty() {
        return None;
    }
    rev_chars.reverse();
    let tail: String = rev_chars.iter().collect();

    // 1. If the entire trailing hiragana run is a direct lexical hit, convert all of it
    if has_real_dict_entry(engine, &tail) {
        return Some(tail);
    }

    // 2. Otherwise, find the longest lexical suffix (>= 2 chars) immediately after a particle/boundary char
    let n = rev_chars.len();
    let is_boundary = |ch: char| {
        matches!(
            ch,
            'は' | 'が' | 'を' | 'に' | 'へ' | 'で' | 'と' | 'も' | 'の' | 'や' | 'か'
                | 'て' | 'た' | 'だ' | 'な' | 'ば' | 'し' | 'よ' | 'ね'
        )
    };
    for start in 1..n.saturating_sub(1) {
        if !is_boundary(rev_chars[start - 1]) {
            continue;
        }
        let sub: String = rev_chars[start..].iter().collect();
        if sub.chars().count() >= 2 && has_real_dict_entry(engine, &sub) {
            return Some(sub);
        }
    }

    // 3. Also check if skipping a leading particle leaves a phrase with a trailing particle (e.g. `はしゃしんを`)
    for start in 1..n.saturating_sub(2) {
        if !is_boundary(rev_chars[start - 1]) {
            continue;
        }
        let sub: String = rev_chars[start..].iter().collect();
        let segs = segment_reading(engine, &sub);
        if segs.len() <= 2
            && segs.first().is_some_and(|s| has_real_dict_entry(engine, s))
        {
            return Some(sub);
        }
    }

    Some(tail)
}
