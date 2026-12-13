//! Dual-mode IME state machine (`SkkHybrid` + `Standard`).
//!
//! Designed to be completely OS-agnostic: Fcitx5 (or CLI simulator / future macOS/Windows frontends)
//! sends normalized `KeyEvent`s + optional `surrounding_text` and renders the returned `ImeResponse`.

use suzuri_skk::{ConvertRequest, RankedCandidate, SuzuriSkkEngine};

use crate::romaji::{RomajiBuffer, ascii_to_fullwidth, hira_to_kata};
use crate::segment::{convert_segment, segment_reading};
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

/// Top-level input style switchable at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputStyle {
    /// SKK-derived hybrid: direct hiragana typing, Shift / StickyShift starts `▽` conversion,
    /// Space converts the full reading with implicit okuri (`とる` -> `取る/撮る/採る`),
    /// while explicit SKK okuri (`▽と*る`) and `q`/`l`/`/` also work seamlessly.
    SkkHybrid,
    /// Standard Japanese IME style: typing enters preedit immediately, Space converts
    /// (single-word directly or multi-bunsetsu automatically with Shift+Left/Right resize).
    Standard,
}

/// Active character mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Hiragana,
    Katakana,
    Latin,
}

#[derive(Debug, Clone)]
pub struct ImeConfig {
    pub style: InputStyle,
    /// Sticky shift key in SkkHybrid mode (default `Some(';')`, `None` to disable).
    pub sticky_shift: Option<char>,
    /// Number of candidates displayed per page in the popup (1..=9, default 9).
    pub page_size: usize,
    /// Show SKK annotations in candidate list.
    pub show_annotations: bool,
}

impl Default for ImeConfig {
    fn default() -> Self {
        Self {
            style: InputStyle::SkkHybrid,
            sticky_shift: Some(';'),
            page_size: 9,
            show_annotations: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct KeyEvent {
    /// X11/Fcitx5 keysym (e.g. `0x0061` for 'a', `0xff0d` for Return, `0x0020` for Space).
    pub sym: u32,
    /// Printable character if any (e.g. `Some('a')`, `Some('A')`, `Some(';')`).
    pub unicode: Option<char>,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub super_key: bool,
    /// Optional surrounding text immediately to the LEFT of the cursor provided by the frontend.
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
    pub preedit: Vec<PreeditSpan>,
    pub cursor_pos: usize,
    pub candidates: Vec<CandidateView>,
    pub cand_cursor: usize,
    pub total_candidates: usize,
    pub mode_label: String,
    pub aux_up: String,
}

#[derive(Debug, Clone)]
struct ConvertSegmentState {
    reading: String,
    candidates: Vec<RankedCandidate>,
    selected: usize,
    top_predicted: Option<String>,
}

#[derive(Debug, Clone)]
enum Phase {
    Idle,
    /// Composing hiragana reading (`▽` in SkkHybrid, underlined preedit in Standard).
    Composing {
        kana: String,
        romaji: RomajiBuffer,
        /// Explicit SKK okuri buffer (non-None only after Shift mid-word in SkkHybrid).
        okuri_kana: Option<String>,
        okuri_romaji: RomajiBuffer,
        /// Abbrev mode (`▽/`): raw ASCII reading lookup without romaji conversion.
        abbrev: bool,
    },
    /// Active conversion with 1+ segments (always 1 segment in SkkHybrid, 1+ in Standard).
    Converting {
        segments: Vec<ConvertSegmentState>,
        active_seg: usize,
        /// Explicit SKK okuri if triggered via `▽stem*okuri`.
        explicit_okuri: Option<String>,
        /// Original reading (for cancelling back to Composing).
        orig_reading: String,
        orig_abbrev: bool,
        /// Snapshot of left context used for this conversion (for accurate commit/correction recording).
        left_context: String,
    },
    /// Inline user dictionary registration (`[辞書登録: 読み「...」]`).
    Registering {
        reading: String,
        surface: String,
        romaji: RomajiBuffer,
    },
}

pub struct ImeSession {
    pub config: ImeConfig,
    pub mode: InputMode,
    phase: Phase,
    /// Direct-mode incremental romaji buffer (used in SkkHybrid idle).
    direct_romaji: RomajiBuffer,
    /// Sticky shift armed (pressed `;` once in SkkHybrid).
    sticky_armed: bool,
    /// Rolling committed left context fallback for apps without Fcitx5 surroundingText.
    rolling_left: String,
    /// Temporary status banner (cleared on next key).
    flash_aux: String,
}

impl ImeSession {
    pub fn new(config: ImeConfig) -> Self {
        Self {
            config,
            mode: InputMode::Hiragana,
            phase: Phase::Idle,
            direct_romaji: RomajiBuffer::new(),
            sticky_armed: false,
            rolling_left: String::new(),
            flash_aux: String::new(),
        }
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
        if let Some(s) = surrounding_left {
            if !s.is_empty() {
                self.rolling_left = tail_chars(s, 80);
            }
        }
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

    /// Current effective left context: prefer Fcitx5 `surrounding_left` when non-empty,
    /// otherwise fall back to rolling session commit history.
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
        };
        match self.config.style {
            InputStyle::SkkHybrid => base.to_string(),
            InputStyle::Standard => format!("{base}[常]"),
        }
    }

    /// Handle mouse click / direct selection of a candidate on the current page (0-based index).
    pub fn select_candidate_on_page(
        &mut self,
        engine: &mut SuzuriSkkEngine,
        page_index: usize,
    ) -> ImeResponse {
        self.flash_aux.clear();
        let page_size = self.config.page_size.clamp(1, 9);
        let mut commit = String::new();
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
                    if segments.len() == 1 || *active_seg + 1 == segments.len() {
                        commit = self.commit_converting(engine);
                    } else {
                        *active_seg += 1;
                    }
                }
            }
        }
        self.build_response(true, commit)
    }

    /// Process a single key press and return the UI delta (`ImeResponse`).
    pub fn handle_key(
        &mut self,
        engine: &mut SuzuriSkkEngine,
        user_dict: Option<&mut UserDictStore>,
        ev: &KeyEvent,
    ) -> ImeResponse {
        self.flash_aux.clear();

        // Update rolling left context cache if frontend sent fresh surrounding text
        if let Some(ref s) = ev.surrounding_left {
            if !s.is_empty() {
                self.rolling_left = tail_chars(s, 80);
            }
        }

        // Ignore Alt / Super shortcuts completely (pass through to WM / Hyprland / app)
        if ev.alt || ev.super_key {
            return self.build_response(false, String::new());
        }

        // Global hotkey: Ctrl+Shift+M toggles SkkHybrid <-> Standard style
        if ev.ctrl && ev.shift && matches!(ev.sym, 0x004d | 0x006d) {
            self.toggle_style();
            return self.build_response(true, String::new());
        }

        // Global Ctrl-j: return to Hiragana from Latin, or commit in active states
        if ev.ctrl && matches!(ev.sym, 0x006a | 0x004a) {
            if self.mode == InputMode::Latin {
                self.mode = InputMode::Hiragana;
                return self.build_response(true, String::new());
            }
        }

        // Latin mode passes everything through directly
        if self.mode == InputMode::Latin {
            if ev.sym == keysym::HENKAN || ev.sym == keysym::HIRAGANA_KATAKANA {
                self.mode = InputMode::Hiragana;
                return self.build_response(true, String::new());
            }
            if ev.sym == keysym::RETURN {
                self.rolling_left.clear();
            } else if ev.sym == keysym::BACKSPACE {
                self.rolling_left.pop();
            } else if !ev.ctrl {
                if let Some(ch) = ev.unicode {
                    if !ch.is_control() {
                        self.append_rolling_left(&ch.to_string());
                    }
                }
            }
            return self.build_response(false, String::new());
        }

        // Inline User-Dict registration state (shared by both styles)
        if matches!(self.phase, Phase::Registering { .. }) {
            return self.handle_registering(engine, user_dict, ev);
        }

        match self.config.style {
            InputStyle::SkkHybrid => self.handle_skk_hybrid(engine, ev),
            InputStyle::Standard => self.handle_standard(engine, ev),
        }
    }

    // -------------------------------------------------------------------------
    // Mode 1: SKK-Derived Hybrid (`SkkHybrid`)
    // -------------------------------------------------------------------------

    fn handle_skk_hybrid(&mut self, engine: &mut SuzuriSkkEngine, ev: &KeyEvent) -> ImeResponse {
        // Dispatch based on current phase
        match self.phase {
            Phase::Idle => self.skk_handle_idle(engine, ev),
            Phase::Composing { .. } => self.skk_handle_composing(engine, ev),
            Phase::Converting { .. } => self.skk_handle_converting(engine, ev),
            Phase::Registering { .. } => self.build_response(false, String::new()),
        }
    }

    fn skk_handle_idle(&mut self, engine: &mut SuzuriSkkEngine, ev: &KeyEvent) -> ImeResponse {
        // Ctrl shortcuts
        if ev.ctrl {
            match ev.sym {
                // Ctrl-g: clear pending romaji / sticky shift
                0x0067 => {
                    if !self.direct_romaji.is_empty() || self.sticky_armed {
                        self.direct_romaji.clear();
                        self.sticky_armed = false;
                        return self.build_response(true, String::new());
                    }
                    return self.build_response(false, String::new());
                }
                // Ctrl-j: flush pending `n` -> `ん` or switch back to Hiragana
                0x006a => {
                    let flushed = self.direct_romaji.flush_for_convert();
                    let out = self.apply_kana_mode(&flushed);
                    self.sticky_armed = false;
                    self.mode = InputMode::Hiragana;
                    self.append_rolling_left(&out);
                    return self.build_response(true, out);
                }
                // Ctrl-z: undo last correction memory entry (pass-through false? Only if user pressed Ctrl+Shift+Z or keep normal app Ctrl-z!)
                _ => return self.build_response(false, String::new()),
            }
        }

        match ev.sym {
            keysym::BACKSPACE => {
                if self.sticky_armed {
                    self.sticky_armed = false;
                    return self.build_response(true, String::new());
                }
                if self.direct_romaji.pop_char() {
                    return self.build_response(true, String::new());
                }
                self.rolling_left.pop();
                return self.build_response(false, String::new());
            }
            keysym::RETURN => {
                self.sticky_armed = false;
                if !self.direct_romaji.is_empty() {
                    let raw = self.direct_romaji.flush_all();
                    let out = self.apply_kana_mode(&raw);
                    self.append_rolling_left(&out);
                    return self.build_response(true, out);
                }
                self.rolling_left.clear();
                return self.build_response(false, String::new());
            }
            keysym::ESCAPE => {
                if !self.direct_romaji.is_empty() || self.sticky_armed {
                    self.direct_romaji.clear();
                    self.sticky_armed = false;
                    return self.build_response(true, String::new());
                }
                return self.build_response(false, String::new());
            }
            keysym::LEFT | keysym::RIGHT | keysym::UP | keysym::DOWN | keysym::HOME | keysym::END => {
                // Cursor moved outside our control; clear rolling fallback if no surrounding text
                if ev.surrounding_left.as_deref().unwrap_or("").is_empty() {
                    self.rolling_left.clear();
                }
                return self.build_response(false, String::new());
            }
            keysym::EISU_TOGGLE => {
                self.mode = InputMode::Latin;
                self.direct_romaji.clear();
                self.sticky_armed = false;
                return self.build_response(true, String::new());
            }
            _ => {}
        }

        let Some(ch) = ev.unicode else {
            return self.build_response(false, String::new());
        };
        if ch.is_control() {
            return self.build_response(false, String::new());
        }

        // Sticky shift check (e.g. ';')
        if self.config.sticky_shift == Some(ch) && !ev.shift {
            let flushed = self.direct_romaji.flush_for_convert();
            if self.sticky_armed {
                // Pressing sticky shift twice emits literal ';'
                self.sticky_armed = false;
                let mut out = self.apply_kana_mode(&flushed);
                out.push(ch);
                self.append_rolling_left(&out);
                return self.build_response(true, out);
            } else {
                // Flush pending `n` before arming sticky shift
                let out = self.apply_kana_mode(&flushed);
                self.append_rolling_left(&out);
                self.sticky_armed = true;
                return self.build_response(true, out);
            }
        }

        // SKK command keys when sticky is NOT armed and direct_romaji has no prefix conflict
        if !self.sticky_armed && !ev.shift {
            match ch {
                'q' if self.direct_romaji.is_empty() || self.direct_romaji.pending() == "n" => {
                    let flushed = self.direct_romaji.flush_for_convert();
                    let out = self.apply_kana_mode(&flushed);
                    self.append_rolling_left(&out);
                    self.mode = match self.mode {
                        InputMode::Hiragana => InputMode::Katakana,
                        InputMode::Katakana => InputMode::Hiragana,
                        InputMode::Latin => InputMode::Hiragana,
                    };
                    return self.build_response(true, out);
                }
                'l' if self.direct_romaji.is_empty() || self.direct_romaji.pending() == "n" => {
                    let flushed = self.direct_romaji.flush_for_convert();
                    let out = self.apply_kana_mode(&flushed);
                    self.append_rolling_left(&out);
                    self.mode = InputMode::Latin;
                    return self.build_response(true, out);
                }
                '/' if self.direct_romaji.is_empty() || self.direct_romaji.pending() == "n" => {
                    let flushed = self.direct_romaji.flush_for_convert();
                    let out = self.apply_kana_mode(&flushed);
                    self.append_rolling_left(&out);
                    self.phase = Phase::Composing {
                        kana: String::new(),
                        romaji: RomajiBuffer::new(),
                        okuri_kana: None,
                        okuri_romaji: RomajiBuffer::new(),
                        abbrev: true,
                    };
                    return self.build_response(true, out);
                }
                _ => {}
            }
        }

        // Shift + letter OR sticky_armed + letter -> enter `▽` Composing!
        let start_henkan = (ch.is_ascii_uppercase() || (self.sticky_armed && ch.is_ascii_alphabetic()))
            && ch.is_ascii_alphabetic();
        if start_henkan {
            self.sticky_armed = false;
            let flushed = self.direct_romaji.flush_for_convert();
            let pre_commit = self.apply_kana_mode(&flushed);
            self.direct_romaji.clear();
            self.append_rolling_left(&pre_commit);

            let mut romaji = RomajiBuffer::new();
            let kana = romaji.push_char(ch.to_ascii_lowercase());
            self.phase = Phase::Composing {
                kana,
                romaji,
                okuri_kana: None,
                okuri_romaji: RomajiBuffer::new(),
                abbrev: false,
            };
            let _ = engine; // unused in idle->composing
            return self.build_response(true, pre_commit);
        }

        // Otherwise normal direct romaji input
        self.sticky_armed = false;
        if ch.is_ascii_alphabetic() || matches!(ch, ',' | '.' | '-' | '[' | ']' | '\'') {
            let hira = self.direct_romaji.push_char(ch.to_ascii_lowercase());
            let out = self.apply_kana_mode(&hira);
            self.append_rolling_left(&out);
            return self.build_response(true, out);
        }

        // Non-romaji printable char (digits, space, symbols): flush pending `n` and emit directly
        let flushed = self.direct_romaji.flush_for_convert();
        let mut out = self.apply_kana_mode(&flushed);
        self.direct_romaji.clear();
        out.push(ch);
        self.append_rolling_left(&out);
        self.build_response(true, out)
    }

    fn skk_handle_composing(&mut self, engine: &mut SuzuriSkkEngine, ev: &KeyEvent) -> ImeResponse {
        // Ctrl-g or Esc cancels `▽` back to Idle
        if ev.sym == keysym::ESCAPE || (ev.ctrl && ev.sym == 0x0067) {
            self.phase = Phase::Idle;
            self.sticky_armed = false;
            return self.build_response(true, String::new());
        }

        // Enter or Ctrl-j commits raw reading without conversion
        if ev.sym == keysym::RETURN || (ev.ctrl && ev.sym == 0x006a) {
            let commit = if let Phase::Composing {
                kana,
                romaji,
                okuri_kana,
                okuri_romaji,
                abbrev,
            } = &mut self.phase
            {
                if *abbrev {
                    kana.clone()
                } else {
                    let mut s = kana.clone();
                    s.push_str(&romaji.flush_all());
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
            self.append_rolling_left(&commit);
            return self.build_response(true, commit);
        }

        // Backspace edits composing buffer
        if ev.sym == keysym::BACKSPACE {
            if self.sticky_armed {
                self.sticky_armed = false;
                return self.build_response(true, String::new());
            }
            let mut should_idle = false;
            if let Phase::Composing {
                kana,
                romaji,
                okuri_kana,
                okuri_romaji,
                ..
            } = &mut self.phase
            {
                if okuri_romaji.pop_char() {
                    // removed pending okuri romaji
                } else if let Some(ok) = okuri_kana {
                    if ok.pop().is_none() {
                        *okuri_kana = None;
                    }
                } else if romaji.pop_char() {
                    // removed pending stem romaji
                } else if kana.pop().is_none() {
                    should_idle = true;
                }
            }
            if should_idle {
                self.phase = Phase::Idle;
            }
            return self.build_response(true, String::new());
        }

        // Space or Henkan triggers conversion!
        if ev.sym == keysym::SPACE || ev.sym == keysym::HENKAN {
            return self.skk_trigger_convert(engine, ev.surrounding_left.as_deref());
        }

        let Some(ch) = ev.unicode else {
            return self.build_response(true, String::new());
        };
        if ev.ctrl || ch.is_control() {
            return self.build_response(true, String::new());
        }

        // Abbrev mode (`▽/`): accept raw ASCII characters directly
        let is_abbrev = matches!(self.phase, Phase::Composing { abbrev: true, .. });
        if is_abbrev {
            if let Phase::Composing { kana, .. } = &mut self.phase {
                kana.push(ch);
            }
            return self.build_response(true, String::new());
        }

        // `q` in `▽` converts composing buffer directly to Katakana (or opposite kana) and commits!
        if ch == 'q' && !ev.shift && !self.sticky_armed {
            let can_q = match &self.phase {
                Phase::Composing { romaji, okuri_kana, .. } => {
                    okuri_kana.is_none() && (romaji.is_empty() || romaji.pending() == "n")
                }
                _ => false,
            };
            if can_q {
                let mut text = String::new();
                if let Phase::Composing { kana, romaji, .. } = &mut self.phase {
                    text.push_str(kana);
                    text.push_str(&romaji.flush_for_convert());
                }
                let out = match self.mode {
                    InputMode::Hiragana => hira_to_kata(&text),
                    InputMode::Katakana => text,
                    InputMode::Latin => text,
                };
                self.phase = Phase::Idle;
                self.append_rolling_left(&out);
                return self.build_response(true, out);
            }
        }

        // Sticky shift mid-word arms explicit SKK okuri (`▽stem*okuri`)
        if self.config.sticky_shift == Some(ch) && !ev.shift {
            self.sticky_armed = !self.sticky_armed;
            return self.build_response(true, String::new());
        }

        // Shift + letter (or sticky_armed + letter) mid-word -> explicit SKK okuri!
        let trigger_okuri =
            (ch.is_ascii_uppercase() || (self.sticky_armed && ch.is_ascii_alphabetic()))
                && ch.is_ascii_alphabetic();
        if trigger_okuri {
            self.sticky_armed = false;
            let mut auto_convert = false;
            if let Phase::Composing {
                kana,
                romaji,
                okuri_kana,
                okuri_romaji,
                ..
            } = &mut self.phase
            {
                let fl = romaji.flush_for_convert();
                kana.push_str(&fl);
                if !kana.is_empty() {
                    // Handle geminate consonant in SKK okuri (e.g. `KaTte` where pending `t` was typed)
                    if romaji.pending().len() == 1 && romaji.pending().chars().next() == Some(ch.to_ascii_lowercase()) {
                        kana.push('っ');
                        romaji.clear();
                    }
                    let ok_buf = okuri_kana.get_or_insert_with(String::new);
                    let emitted = okuri_romaji.push_char(ch.to_ascii_lowercase());
                    if !emitted.is_empty() {
                        ok_buf.push_str(&emitted);
                        if okuri_romaji.is_empty() {
                            auto_convert = true;
                        }
                    }
                } else {
                    // Stem still empty -> just keep typing into stem
                    kana.push_str(&romaji.push_char(ch.to_ascii_lowercase()));
                }
            }
            if auto_convert {
                return self.skk_trigger_convert(engine, ev.surrounding_left.as_deref());
            }
            return self.build_response(true, String::new());
        }

        // Normal letter inside `▽`
        self.sticky_armed = false;
        let mut auto_convert = false;
        if let Phase::Composing {
            kana,
            romaji,
            okuri_kana,
            okuri_romaji,
            ..
        } = &mut self.phase
        {
            if let Some(ok_buf) = okuri_kana {
                let emitted = okuri_romaji.push_char(ch.to_ascii_lowercase());
                if !emitted.is_empty() {
                    ok_buf.push_str(&emitted);
                    if okuri_romaji.is_empty() {
                        auto_convert = true;
                    }
                }
            } else {
                kana.push_str(&romaji.push_char(ch.to_ascii_lowercase()));
            }
        }
        if auto_convert {
            return self.skk_trigger_convert(engine, ev.surrounding_left.as_deref());
        }
        self.build_response(true, String::new())
    }

    fn skk_trigger_convert(
        &mut self,
        engine: &SuzuriSkkEngine,
        surrounding_left: Option<&str>,
    ) -> ImeResponse {
        let (reading, explicit_okuri, abbrev) = match &mut self.phase {
            Phase::Composing {
                kana,
                romaji,
                okuri_kana,
                okuri_romaji,
                abbrev,
            } => {
                if !*abbrev {
                    kana.push_str(&romaji.flush_for_convert());
                    if let Some(ok) = okuri_kana {
                        ok.push_str(&okuri_romaji.flush_for_convert());
                    }
                }
                (kana.clone(), okuri_kana.clone(), *abbrev)
            }
            _ => return self.build_response(false, String::new()),
        };

        if reading.is_empty() {
            self.phase = Phase::Idle;
            return self.build_response(true, " ".to_string());
        }

        let left_ctx = self.effective_left_context(surrounding_left);
        let req = ConvertRequest {
            left_context: &left_ctx,
            global_context: &[],
            reading: &reading,
            okuri: explicit_okuri.as_deref(),
            // Implicit okuri ON when no explicit okuri was given (the core suzuri-skk superpower!)
            allow_implicit_okuri: Some(explicit_okuri.is_none() && !abbrev),
        };
        let ranked = engine.convert(&req);
        if ranked.is_empty() {
            // No candidates at all -> enter inline user dictionary registration!
            self.phase = Phase::Registering {
                reading,
                surface: String::new(),
                romaji: RomajiBuffer::new(),
            };
            return self.build_response(true, String::new());
        }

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
            explicit_okuri,
            orig_reading: reading,
            orig_abbrev: abbrev,
            left_context: left_ctx,
        };
        self.build_response(true, String::new())
    }

    fn skk_handle_converting(&mut self, engine: &mut SuzuriSkkEngine, ev: &KeyEvent) -> ImeResponse {
        let page_size = self.config.page_size.clamp(1, 9);

        // Ctrl-r: jump straight to inline user dictionary registration for current reading
        if ev.ctrl && ev.sym == 0x0072 {
            let reading = match &self.phase {
                Phase::Converting { orig_reading, .. } => orig_reading.clone(),
                _ => String::new(),
            };
            if !reading.is_empty() {
                self.phase = Phase::Registering {
                    reading,
                    surface: String::new(),
                    romaji: RomajiBuffer::new(),
                };
                return self.build_response(true, String::new());
            }
        }

        // Cancel conversion back to `▽` composing (Esc / Ctrl-g / Backspace)
        if ev.sym == keysym::ESCAPE
            || (ev.ctrl && ev.sym == 0x0067)
            || ev.sym == keysym::BACKSPACE
        {
            if let Phase::Converting {
                orig_reading,
                orig_abbrev,
                explicit_okuri,
                ..
            } = &self.phase
            {
                let mut kana = orig_reading.clone();
                if let Some(ok) = explicit_okuri {
                    kana.push_str(ok);
                }
                self.phase = Phase::Composing {
                    kana,
                    romaji: RomajiBuffer::new(),
                    okuri_kana: None,
                    okuri_romaji: RomajiBuffer::new(),
                    abbrev: *orig_abbrev,
                };
            }
            return self.build_response(true, String::new());
        }

        // Commit on Enter or Ctrl-j
        if ev.sym == keysym::RETURN || (ev.ctrl && ev.sym == 0x006a) {
            let commit = self.commit_converting(engine);
            return self.build_response(true, commit);
        }

        // Next candidate: Space / Down / Tab / Henkan
        if ev.sym == keysym::SPACE
            || ev.sym == keysym::DOWN
            || ev.sym == keysym::TAB
            || ev.sym == keysym::HENKAN
        {
            let mut enter_register = None;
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
                    } else {
                        // Cycled past end -> offer inline dictionary registration!
                        enter_register = Some(orig_reading.clone());
                    }
                }
            }
            if let Some(reading) = enter_register {
                self.phase = Phase::Registering {
                    reading,
                    surface: String::new(),
                    romaji: RomajiBuffer::new(),
                };
            }
            return self.build_response(true, String::new());
        }

        // Previous candidate: Up / Shift-Tab / `x`
        if ev.sym == keysym::UP
            || ev.sym == keysym::ISO_LEFT_TAB
            || (!ev.ctrl && !ev.shift && ev.unicode == Some('x'))
        {
            let mut cancel_back = None;
            if let Phase::Converting {
                segments,
                active_seg,
                orig_reading,
                orig_abbrev,
                explicit_okuri,
                ..
            } = &mut self.phase
            {
                if let Some(seg) = segments.get_mut(*active_seg) {
                    if seg.selected > 0 {
                        seg.selected -= 1;
                    } else {
                        let mut kana = orig_reading.clone();
                        if let Some(ok) = explicit_okuri {
                            kana.push_str(ok);
                        }
                        cancel_back = Some((kana, *orig_abbrev));
                    }
                }
            }
            if let Some((kana, abbrev)) = cancel_back {
                self.phase = Phase::Composing {
                    kana,
                    romaji: RomajiBuffer::new(),
                    okuri_kana: None,
                    okuri_romaji: RomajiBuffer::new(),
                    abbrev,
                };
            }
            return self.build_response(true, String::new());
        }

        // Page Down / Page Up
        if ev.sym == keysym::PAGE_DOWN || ev.sym == keysym::PAGE_UP {
            if let Phase::Converting {
                segments,
                active_seg,
                ..
            } = &mut self.phase
            {
                if let Some(seg) = segments.get_mut(*active_seg) {
                    if ev.sym == keysym::PAGE_DOWN {
                        seg.selected = (seg.selected + page_size).min(seg.candidates.len().saturating_sub(1));
                    } else {
                        seg.selected = seg.selected.saturating_sub(page_size);
                    }
                }
            }
            return self.build_response(true, String::new());
        }

        // Number key 1..=9 selects candidate on current page immediately!
        if !ev.ctrl && !ev.shift {
            if let Some(ch) = ev.unicode {
                if ('1'..='9').contains(&ch) {
                    let idx = (ch as usize) - ('1' as usize);
                    if idx < page_size {
                        return self.select_candidate_on_page(engine, idx);
                    }
                }
            }
        }

        // SKK signature flow: any other printable key auto-commits current candidate AND processes the new key!
        if !ev.ctrl {
            if let Some(ch) = ev.unicode {
                if !ch.is_control() {
                    let committed = self.commit_converting(engine);
                    let mut next_ev = ev.clone();
                    // Update surrounding context with the just-committed surface!
                    next_ev.surrounding_left = Some(self.rolling_left.clone());
                    let mut resp = self.skk_handle_idle(engine, &next_ev);
                    let mut combined = committed;
                    combined.push_str(&resp.commit);
                    resp.commit = combined;
                    resp.handled = true;
                    return resp;
                }
            }
        }

        self.build_response(true, String::new())
    }

    // -------------------------------------------------------------------------
    // Mode 2: Standard Japanese IME (`Standard`)
    // -------------------------------------------------------------------------

    fn handle_standard(&mut self, engine: &mut SuzuriSkkEngine, ev: &KeyEvent) -> ImeResponse {
        match self.phase {
            Phase::Idle => self.std_handle_idle(engine, ev),
            Phase::Composing { .. } => self.std_handle_composing(engine, ev),
            Phase::Converting { .. } => self.std_handle_converting(engine, ev),
            Phase::Registering { .. } => self.build_response(false, String::new()),
        }
    }

    fn std_handle_idle(&mut self, engine: &mut SuzuriSkkEngine, ev: &KeyEvent) -> ImeResponse {
        if ev.ctrl {
            return self.build_response(false, String::new());
        }
        match ev.sym {
            keysym::BACKSPACE => {
                self.rolling_left.pop();
                return self.build_response(false, String::new());
            }
            keysym::RETURN => {
                self.rolling_left.clear();
                return self.build_response(false, String::new());
            }
            keysym::LEFT | keysym::RIGHT | keysym::UP | keysym::DOWN | keysym::HOME | keysym::END => {
                if ev.surrounding_left.as_deref().unwrap_or("").is_empty() {
                    self.rolling_left.clear();
                }
                return self.build_response(false, String::new());
            }
            keysym::EISU_TOGGLE => {
                self.mode = InputMode::Latin;
                return self.build_response(true, String::new());
            }
            _ => {}
        }

        let Some(ch) = ev.unicode else {
            return self.build_response(false, String::new());
        };
        if ch.is_control() {
            return self.build_response(false, String::new());
        }

        // Alphabetic or romaji-punctuation starts Composing immediately!
        if ch.is_ascii_alphabetic() || matches!(ch, ',' | '.' | '-' | '[' | ']') {
            let mut romaji = RomajiBuffer::new();
            let kana = romaji.push_char(ch.to_ascii_lowercase());
            self.phase = Phase::Composing {
                kana,
                romaji,
                okuri_kana: None,
                okuri_romaji: RomajiBuffer::new(),
                abbrev: false,
            };
            let _ = engine;
            return self.build_response(true, String::new());
        }

        // Space/digits/other symbols pass through (updating rolling context)
        self.append_rolling_left(&ch.to_string());
        self.build_response(false, String::new())
    }

    fn std_handle_composing(&mut self, engine: &mut SuzuriSkkEngine, ev: &KeyEvent) -> ImeResponse {
        // Cancel composing
        if ev.sym == keysym::ESCAPE || (ev.ctrl && ev.sym == 0x0067) {
            self.phase = Phase::Idle;
            return self.build_response(true, String::new());
        }

        // Function keys F6-F10: immediate Hiragana / Katakana / Fullwidth / ASCII commit
        if matches!(ev.sym, keysym::F6 | keysym::F7 | keysym::F9 | keysym::F10) {
            let raw = self.extract_composing_text();
            let out = match ev.sym {
                keysym::F6 => raw,
                keysym::F7 => hira_to_kata(&raw),
                keysym::F9 => ascii_to_fullwidth(&raw),
                keysym::F10 => raw,
                _ => raw,
            };
            self.phase = Phase::Idle;
            self.append_rolling_left(&out);
            return self.build_response(true, out);
        }

        // Enter commits composing hiragana/katakana directly
        if ev.sym == keysym::RETURN || (ev.ctrl && ev.sym == 0x006a) {
            let raw = self.extract_composing_text();
            let out = self.apply_kana_mode(&raw);
            self.phase = Phase::Idle;
            self.append_rolling_left(&out);
            return self.build_response(true, out);
        }

        // Backspace
        if ev.sym == keysym::BACKSPACE {
            let mut become_idle = false;
            if let Phase::Composing { kana, romaji, .. } = &mut self.phase {
                if !romaji.pop_char() && kana.pop().is_none() {
                    become_idle = true;
                }
                if kana.is_empty() && romaji.is_empty() {
                    become_idle = true;
                }
            }
            if become_idle {
                self.phase = Phase::Idle;
            }
            return self.build_response(true, String::new());
        }

        // Space / Henkan -> Segment + Convert!
        if ev.sym == keysym::SPACE || ev.sym == keysym::HENKAN {
            let reading = self.extract_composing_text();
            if reading.is_empty() {
                self.phase = Phase::Idle;
                return self.build_response(true, " ".to_string());
            }
            return self.std_trigger_convert(engine, &reading, ev.surrounding_left.as_deref());
        }

        // Printable input continues composing
        if !ev.ctrl {
            if let Some(ch) = ev.unicode {
                if !ch.is_control() {
                    if let Phase::Composing { kana, romaji, .. } = &mut self.phase {
                        if ch.is_ascii_alphabetic()
                            || matches!(ch, ',' | '.' | '-' | '[' | ']' | '\'')
                        {
                            kana.push_str(&romaji.push_char(ch.to_ascii_lowercase()));
                        } else {
                            kana.push_str(&romaji.flush_for_convert());
                            romaji.clear();
                            kana.push(ch);
                        }
                    }
                    return self.build_response(true, String::new());
                }
            }
        }

        self.build_response(true, String::new())
    }

    fn std_trigger_convert(
        &mut self,
        engine: &SuzuriSkkEngine,
        reading: &str,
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
            orig_abbrev: false,
            left_context: base_left,
        };
        self.build_response(true, String::new())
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
            let cands = convert_segment(engine, &running_left, r);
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

    fn std_handle_converting(&mut self, engine: &mut SuzuriSkkEngine, ev: &KeyEvent) -> ImeResponse {
        let page_size = self.config.page_size.clamp(1, 9);

        // Ctrl-r: register active segment reading
        if ev.ctrl && ev.sym == 0x0072 {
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
                self.phase = Phase::Registering {
                    reading,
                    surface: String::new(),
                    romaji: RomajiBuffer::new(),
                };
                return self.build_response(true, String::new());
            }
        }

        // Cancel back to raw composing hiragana
        if ev.sym == keysym::ESCAPE
            || (ev.ctrl && ev.sym == 0x0067)
            || ev.sym == keysym::BACKSPACE
        {
            if let Phase::Converting { orig_reading, .. } = &self.phase {
                self.phase = Phase::Composing {
                    kana: orig_reading.clone(),
                    romaji: RomajiBuffer::new(),
                    okuri_kana: None,
                    okuri_romaji: RomajiBuffer::new(),
                    abbrev: false,
                };
            }
            return self.build_response(true, String::new());
        }

        // Commit all segments
        if ev.sym == keysym::RETURN || (ev.ctrl && ev.sym == 0x006a) {
            let commit = self.commit_converting(engine);
            return self.build_response(true, commit);
        }

        // Shift+Left / Shift+Right: shrink / grow active segment boundary by 1 char!
        if ev.shift && (ev.sym == keysym::LEFT || ev.sym == keysym::RIGHT) {
            self.std_resize_active_segment(engine, ev.sym == keysym::RIGHT);
            return self.build_response(true, String::new());
        }

        // Left / Right: switch active segment
        if !ev.shift && (ev.sym == keysym::LEFT || ev.sym == keysym::RIGHT) {
            if let Phase::Converting {
                segments,
                active_seg,
                ..
            } = &mut self.phase
            {
                if ev.sym == keysym::LEFT {
                    *active_seg = active_seg.saturating_sub(1);
                } else if *active_seg + 1 < segments.len() {
                    *active_seg += 1;
                }
            }
            return self.build_response(true, String::new());
        }

        // Next / Previous candidate for active segment
        if ev.sym == keysym::SPACE
            || ev.sym == keysym::DOWN
            || ev.sym == keysym::TAB
            || ev.sym == keysym::HENKAN
        {
            if let Phase::Converting {
                segments,
                active_seg,
                ..
            } = &mut self.phase
            {
                if let Some(seg) = segments.get_mut(*active_seg) {
                    if !seg.candidates.is_empty() {
                        seg.selected = (seg.selected + 1) % seg.candidates.len();
                    }
                }
            }
            return self.build_response(true, String::new());
        }

        if ev.sym == keysym::UP || ev.sym == keysym::ISO_LEFT_TAB {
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
                    }
                }
            }
            return self.build_response(true, String::new());
        }

        // Page Up / Down
        if ev.sym == keysym::PAGE_DOWN || ev.sym == keysym::PAGE_UP {
            if let Phase::Converting {
                segments,
                active_seg,
                ..
            } = &mut self.phase
            {
                if let Some(seg) = segments.get_mut(*active_seg) {
                    if ev.sym == keysym::PAGE_DOWN {
                        seg.selected =
                            (seg.selected + page_size).min(seg.candidates.len().saturating_sub(1));
                    } else {
                        seg.selected = seg.selected.saturating_sub(page_size);
                    }
                }
            }
            return self.build_response(true, String::new());
        }

        // Number key 1..=9 picks candidate on current page
        if !ev.ctrl && !ev.shift {
            if let Some(ch) = ev.unicode {
                if ('1'..='9').contains(&ch) {
                    let idx = (ch as usize) - ('1' as usize);
                    if idx < page_size {
                        return self.select_candidate_on_page(engine, idx);
                    }
                }
            }
        }

        // Any other typing key commits current conversion and starts next composing!
        if !ev.ctrl {
            if let Some(ch) = ev.unicode {
                if !ch.is_control() {
                    let committed = self.commit_converting(engine);
                    let mut next_ev = ev.clone();
                    next_ev.surrounding_left = Some(self.rolling_left.clone());
                    let mut resp = self.std_handle_idle(engine, &next_ev);
                    let mut combined = committed;
                    combined.push_str(&resp.commit);
                    resp.commit = combined;
                    resp.handled = true;
                    return resp;
                }
            }
        }

        self.build_response(true, String::new())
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
                    // Take 1 char from the tail (everything after `idx`)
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
                    // Shrink active segment by 1 char if len > 1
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

        // Keep already-chosen segments before `active_idx`, re-convert from `active_idx` onward
        let prefix_segs: Vec<ConvertSegmentState> = match &self.phase {
            Phase::Converting { segments, .. } => segments[..active_idx].to_vec(),
            _ => Vec::new(),
        };
        let mut running_left = base_left.clone();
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
    // Inline User Dictionary Registration
    // -------------------------------------------------------------------------

    fn handle_registering(
        &mut self,
        engine: &mut SuzuriSkkEngine,
        user_dict: Option<&mut UserDictStore>,
        ev: &KeyEvent,
    ) -> ImeResponse {
        if ev.sym == keysym::ESCAPE || (ev.ctrl && ev.sym == 0x0067) {
            self.phase = Phase::Idle;
            self.flash_aux = "辞書登録をキャンセルしました".to_string();
            return self.build_response(true, String::new());
        }

        if ev.sym == keysym::BACKSPACE {
            if let Phase::Registering {
                surface, romaji, ..
            } = &mut self.phase
            {
                if !romaji.pop_char() {
                    surface.pop();
                }
            }
            return self.build_response(true, String::new());
        }

        if ev.sym == keysym::RETURN || (ev.ctrl && ev.sym == 0x006a) {
            let (reading, mut surface) = match &mut self.phase {
                Phase::Registering {
                    reading,
                    surface,
                    romaji,
                } => {
                    surface.push_str(&romaji.flush_all());
                    (reading.clone(), surface.clone())
                }
                _ => return self.build_response(true, String::new()),
            };
            surface = surface.trim().to_string();
            self.phase = Phase::Idle;
            if !reading.is_empty() && !surface.is_empty() {
                if let Some(store) = user_dict {
                    let _ = store.add_and_save(&mut engine.dict, &reading, &surface, Some("ユーザー登録"));
                } else {
                    engine
                        .dict
                        .add_user_word(&reading, &surface, Some("ユーザー登録"));
                }
                self.flash_aux = format!("辞書登録しました: {reading} → {surface}");
                self.append_rolling_left(&surface);
                return self.build_response(true, surface);
            }
            return self.build_response(true, String::new());
        }

        if !ev.ctrl {
            if let Some(ch) = ev.unicode {
                if !ch.is_control() {
                    if let Phase::Registering {
                        surface, romaji, ..
                    } = &mut self.phase
                    {
                        // Allow direct non-ASCII or ASCII input (use romaji only for lowercase when desired?
                        // Actually direct raw input lets users type English/kanji/pasted text cleanly!)
                        surface.push_str(&romaji.flush_all());
                        surface.push(ch);
                    }
                }
            }
        }
        self.build_response(true, String::new())
    }

    // -------------------------------------------------------------------------
    // Shared Commit & View Builder
    // -------------------------------------------------------------------------

    fn commit_converting(&mut self, engine: &mut SuzuriSkkEngine) -> String {
        let phase = std::mem::replace(&mut self.phase, Phase::Idle);
        let Phase::Converting {
            segments,
            explicit_okuri,
            left_context,
            ..
        } = phase
        else {
            return String::new();
        };

        let mut committed = String::new();
        let mut running_left = left_context;
        for (i, seg) in segments.iter().enumerate() {
            if let Some(chosen) = seg.candidates.get(seg.selected) {
                let surf = &chosen.candidate.surface;
                let ok = if i == 0 {
                    explicit_okuri.as_deref()
                } else {
                    None
                };
                engine.commit(
                    &seg.reading,
                    ok,
                    &running_left,
                    surf,
                    seg.top_predicted.as_deref(),
                );
                committed.push_str(surf);
                running_left.push_str(surf);
            }
        }
        self.append_rolling_left(&committed);
        committed
    }

    fn extract_composing_text(&mut self) -> String {
        if let Phase::Composing { kana, romaji, .. } = &mut self.phase {
            let mut s = kana.clone();
            s.push_str(&romaji.flush_all());
            s
        } else {
            String::new()
        }
    }

    fn apply_kana_mode(&self, hira: &str) -> String {
        match self.mode {
            InputMode::Katakana => hira_to_kata(hira),
            _ => hira.to_string(),
        }
    }

    fn build_response(&self, handled: bool, commit: String) -> ImeResponse {
        let mut preedit = Vec::new();
        let mut candidates = Vec::new();
        let mut cand_cursor = 0usize;
        let mut total_candidates = 0usize;
        let mut aux_up = self.flash_aux.clone();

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
                romaji,
                okuri_kana,
                okuri_romaji,
                abbrev,
            } => {
                let mut text = String::new();
                if self.config.style == InputStyle::SkkHybrid {
                    text.push('▽');
                    if *abbrev {
                        text.push('/');
                    }
                }
                text.push_str(kana);
                text.push_str(romaji.pending());
                if let Some(ok) = okuri_kana {
                    text.push('*');
                    text.push_str(ok);
                    text.push_str(okuri_romaji.pending());
                }
                preedit.push(PreeditSpan {
                    text,
                    style: PreeditStyle::Underline,
                });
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
                    let text = if i == 0 && self.config.style == InputStyle::SkkHybrid {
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
                    let page_size = self.config.page_size.clamp(1, 9);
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
                            label: format!("{}", offset + 1),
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
                surface,
                romaji,
            } => {
                let mut text = String::new();
                text.push_str(surface);
                text.push_str(romaji.pending());
                preedit.push(PreeditSpan {
                    text,
                    style: PreeditStyle::Highlight,
                });
                aux_up = format!("辞書登録「{reading}」→ 表記を入力して Enter（Esc で中止）");
            }
        }

        let cursor_pos = preedit.iter().map(|p| p.text.len()).sum();
        ImeResponse {
            handled,
            commit,
            preedit,
            cursor_pos,
            candidates,
            cand_cursor,
            total_candidates,
            mode_label: self.mode_label(),
            aux_up,
        }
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
