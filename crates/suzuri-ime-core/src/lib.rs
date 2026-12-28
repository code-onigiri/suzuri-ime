//! `suzuri-ime-core`: OS-agnostic Pure-Rust IME state machine powered by `suzuri-skk`.

pub mod bilingual;
pub mod dynamic;
pub mod keymap;
pub mod romaji;
pub mod segment;
pub mod state;
pub mod user_dict;

pub use bilingual::BilingualCasePolicy;
pub use keymap::{ALL_ACTIONS, Action, KeyChord, KeyMap, default_keymap_path};
pub use romaji::{
    PunctStyle, RomajiBuffer, RomajiPreset, RomajiRules, ascii_to_fullwidth,
    default_custom_romaji_path, hira_to_halfwidth_kata, hira_to_kata, kata_to_hira,
};
pub use state::{
    CandidateView, ImeConfig, ImeResponse, ImeSession, InputMode, InputStyle, KeyEvent,
    PreeditSpan, PreeditStyle, SelectKeys, ShiftAction, keysym,
};
pub use user_dict::{
    HistoryStore, UserDictStore, default_history_path, default_user_data_dir,
    default_user_dict_path,
};

#[cfg(test)]
mod tests {
    use super::*;
    use suzuri_skk::{EngineConfig, SkkDict, SuzuriSkkEngine};

    fn test_engine() -> SuzuriSkkEngine {
        let skk = "\
;; okuri-ari entries.
とr /取/撮/採/
とm /止/留/
かw /変/代/替/
;; okuri-nasi entries.
しゃしん /写真/
にほんご /日本語/
にゅうりょく /入力/
かんじ /漢字/感じ/
こうせい /校正/構成/
すずり /硯/
はつねみく /初音ミク/
rust /Rust/
ai /AI/
";
        let dict = SkkDict::from_str_skk(skk);
        SuzuriSkkEngine::new(dict, None, EngineConfig::default())
    }

    fn type_keys(
        session: &mut ImeSession,
        engine: &mut SuzuriSkkEngine,
        seq: &[KeyEvent],
    ) -> (String, ImeResponse) {
        let mut committed = String::new();
        let mut last = session.handle_key(engine, None, &KeyEvent::special(0));
        for ev in seq {
            last = session.handle_key(engine, None, ev);
            committed.push_str(&last.commit);
        }
        (committed, last)
    }

    #[test]
    fn skk_hybrid_implicit_okuri_and_home_row_select() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig {
            style: InputStyle::SkkHybrid,
            select_keys: SelectKeys::HomeRow,
            ..Default::default()
        });

        let mut keys: Vec<KeyEvent> = "Toru".chars().map(KeyEvent::char_key).collect();
        keys.push(KeyEvent::special(keysym::SPACE));
        let (_, last) = type_keys(&mut sess, &mut engine, &keys);
        assert_eq!(last.candidates[0].label, "a");
        assert_eq!(last.candidates[1].label, "s");

        // Select 2nd candidate with 's'
        let expected = last.candidates[1].surface.clone();
        let r = sess.handle_key(&mut engine, None, &KeyEvent::char_key('s'));
        assert_eq!(r.commit, expected);
    }

    #[test]
    fn fn_keys_preserve_raw_ascii_and_halfwidth_kata() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig {
            style: InputStyle::Standard,
            ..Default::default()
        });

        // `rust` + F10 -> "rust"
        let mut k1: Vec<KeyEvent> = "rust".chars().map(KeyEvent::char_key).collect();
        k1.push(KeyEvent::special(keysym::F10));
        let (c1, _) = type_keys(&mut sess, &mut engine, &k1);
        assert_eq!(c1, "rust");

        // `rust` + F9 -> "ｒｕｓｔ"
        let mut k2: Vec<KeyEvent> = "rust".chars().map(KeyEvent::char_key).collect();
        k2.push(KeyEvent::special(keysym::F9));
        let (c2, _) = type_keys(&mut sess, &mut engine, &k2);
        assert_eq!(c2, "ｒｕｓｔ");

        // `suzuri` + F8 -> "ｽｽﾞﾘ"
        let mut k3: Vec<KeyEvent> = "suzuri".chars().map(KeyEvent::char_key).collect();
        k3.push(KeyEvent::special(keysym::F8));
        let (c3, _) = type_keys(&mut sess, &mut engine, &k3);
        assert_eq!(c3, "ｽｽﾞﾘ");
    }

    #[test]
    fn composing_mid_cursor_edit_and_delete() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig {
            style: InputStyle::Standard,
            ..Default::default()
        });
        // Type `aiueo` -> move Left twice -> insert `ka` -> Delete `u` -> Enter => `あいかえお`
        let mut keys: Vec<KeyEvent> = "aiueo".chars().map(KeyEvent::char_key).collect();
        keys.push(KeyEvent::special(keysym::LEFT));
        keys.push(KeyEvent::special(keysym::LEFT));
        keys.push(KeyEvent::special(keysym::LEFT)); // cursor before `う`
        keys.push(KeyEvent::special(keysym::DELETE)); // delete `う` -> `あい|えお`
        keys.push(KeyEvent::char_key('k'));
        keys.push(KeyEvent::char_key('a')); // `あいか|えお`
        keys.push(KeyEvent::special(keysym::RETURN));
        let (c, _) = type_keys(&mut sess, &mut engine, &keys);
        assert_eq!(c, "あいかえお");
    }

    #[test]
    fn commit_undo_reverts_last_commit_and_correction() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig::default());

        let mut keys: Vec<KeyEvent> = "Kousei".chars().map(KeyEvent::char_key).collect();
        keys.push(KeyEvent::special(keysym::SPACE));
        keys.push(KeyEvent::special(keysym::SPACE)); // pick 構成 (#2 -> triggers correction)
        keys.push(KeyEvent::special(keysym::RETURN));
        let (c, _) = type_keys(&mut sess, &mut engine, &keys);
        assert_eq!(c, "構成");

        // Ctrl+Backspace reverts `構成` (2 chars) back to `▽こうせい`
        let mut undo = KeyEvent::special(keysym::BACKSPACE);
        undo.ctrl = true;
        let r = sess.handle_key(&mut engine, None, &undo);
        assert_eq!(r.delete_surrounding_chars, 2);
        assert_eq!(r.preedit[0].text, "▽こうせい");
    }

    fn ctrl_backspace(surrounding: Option<&str>) -> KeyEvent {
        let mut ev = KeyEvent::special(keysym::BACKSPACE);
        ev.ctrl = true;
        ev.surrounding_left = surrounding.map(String::from);
        ev
    }

    fn commit_kousei(sess: &mut ImeSession, engine: &mut SuzuriSkkEngine, spaces: usize) -> String {
        let mut keys: Vec<KeyEvent> = "Kousei".chars().map(KeyEvent::char_key).collect();
        keys.extend((0..spaces).map(|_| KeyEvent::special(keysym::SPACE)));
        keys.push(KeyEvent::special(keysym::RETURN));
        type_keys(sess, engine, &keys).0
    }

    #[test]
    fn undo_reverts_only_this_sessions_commit() {
        let mut engine = test_engine();
        engine.history.load_tsv_str("M\tこうせい\t校正\t構成\n");
        let mut a = ImeSession::new(ImeConfig::default());
        let mut b = ImeSession::new(ImeConfig::default());

        assert_eq!(commit_kousei(&mut a, &mut engine, 2), "構成");
        let mut keys: Vec<KeyEvent> = "Kanji".chars().map(KeyEvent::char_key).collect();
        keys.push(KeyEvent::special(keysym::SPACE));
        keys.push(KeyEvent::special(keysym::SPACE));
        keys.push(KeyEvent::special(keysym::RETURN));
        assert_eq!(type_keys(&mut b, &mut engine, &keys).0, "感じ");

        a.handle_key(&mut engine, None, &ctrl_backspace(None));
        let tsv = engine.history.serialize_tsv();
        assert!(tsv.contains("M\tこうせい\t校正\t構成\n"), "{tsv}");
        assert!(!tsv.contains("C\tこうせい"), "{tsv}");
        assert!(tsv.contains("C\tかんじ"), "{tsv}");
    }

    #[test]
    fn undo_of_non_learning_commit_keeps_earlier_correction() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig::default());
        commit_kousei(&mut sess, &mut engine, 2);
        let learned = engine.history.serialize_tsv();
        assert!(learned.contains("C\tこうせい"));

        sess.config.enable_history_learning = false;
        commit_kousei(&mut sess, &mut engine, 2);
        let r = sess.handle_key(&mut engine, None, &ctrl_backspace(None));
        assert_eq!(r.delete_surrounding_chars, 2);
        assert_eq!(engine.history.serialize_tsv(), learned);
    }

    #[test]
    fn undo_is_dropped_when_focus_returns_to_different_text() {
        for surrounding in [Some("別の文章"), None] {
            let mut engine = test_engine();
            let mut sess = ImeSession::new(ImeConfig::default());
            commit_kousei(&mut sess, &mut engine, 1);
            sess.focus_out();
            sess.focus_in(surrounding);
            let r = sess.handle_key(&mut engine, None, &ctrl_backspace(surrounding));
            assert_eq!(r.delete_surrounding_chars, 0);
            assert!(!r.handled);
        }
    }

    #[test]
    fn undo_survives_focus_change_when_committed_text_is_still_there() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig::default());
        let text = format!("この{}", commit_kousei(&mut sess, &mut engine, 1));
        sess.focus_out();
        sess.focus_in(Some(&text));
        let r = sess.handle_key(&mut engine, None, &ctrl_backspace(Some(&text)));
        assert_eq!(r.delete_surrounding_chars, 2);
    }

    #[test]
    fn undo_is_refused_when_surrounding_or_later_commit_moved_past_it() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig::default());
        commit_kousei(&mut sess, &mut engine, 1);
        let r = sess.handle_key(&mut engine, None, &ctrl_backspace(Some("別の文章")));
        assert_eq!(r.delete_surrounding_chars, 0);

        commit_kousei(&mut sess, &mut engine, 1);
        let (extra, _) = type_keys(
            &mut sess,
            &mut engine,
            &[
                KeyEvent::char_key('/'),
                KeyEvent::char_key('x'),
                KeyEvent::special(keysym::RETURN),
            ],
        );
        assert_eq!(extra, "x");
        let r = sess.handle_key(&mut engine, None, &ctrl_backspace(None));
        assert_eq!(r.delete_surrounding_chars, 0);
    }

    #[test]
    fn undo_is_dropped_by_later_commit_ending_with_the_same_text() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig::default());
        let mut keys: Vec<KeyEvent> = "/ai".chars().map(KeyEvent::char_key).collect();
        keys.push(KeyEvent::special(keysym::SPACE));
        keys.push(KeyEvent::special(keysym::RETURN));
        assert_eq!(type_keys(&mut sess, &mut engine, &keys).0, "AI");
        let learned = engine.history.serialize_tsv();

        let mut raw: Vec<KeyEvent> = "/xAI".chars().map(KeyEvent::char_key).collect();
        raw.push(KeyEvent::special(keysym::RETURN));
        assert_eq!(type_keys(&mut sess, &mut engine, &raw).0, "xAI");

        let r = sess.handle_key(&mut engine, None, &ctrl_backspace(None));
        assert_eq!(r.delete_surrounding_chars, 0);
        assert_eq!(engine.history.serialize_tsv(), learned);
    }

    #[test]
    fn recursive_user_dict_registration_and_purge() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig::default());

        // Type unknown reading `▽てすとご` -> Space -> Ctrl-r enters recursive registration
        let mut keys: Vec<KeyEvent> = "Tesutogo".chars().map(KeyEvent::char_key).collect();
        keys.push(KeyEvent::special(keysym::SPACE));
        keys.push(KeyEvent::ctrl_char('r'));
        let (_, r_reg) = type_keys(&mut sess, &mut engine, &keys);
        assert!(r_reg.aux_up.contains("辞書登録"));

        // Inside recursive registration, convert `▽すずり` -> `硯` using normal SKK conversion!
        let mut sub_keys: Vec<KeyEvent> = "Suzuri".chars().map(KeyEvent::char_key).collect();
        sub_keys.push(KeyEvent::special(keysym::SPACE));
        sub_keys.push(KeyEvent::special(keysym::RETURN)); // commits `硯` into registration buffer
        sub_keys.push(KeyEvent::special(keysym::RETURN)); // finishes registration!
        let (committed, _) = type_keys(&mut sess, &mut engine, &sub_keys);
        assert_eq!(committed, "硯");

        // Now `▽てすとご` converts directly to `硯`, and `X` purges it!
        let mut k2: Vec<KeyEvent> = "Tesutogo".chars().map(KeyEvent::char_key).collect();
        k2.push(KeyEvent::special(keysym::SPACE));
        let (_, r2) = type_keys(&mut sess, &mut engine, &k2);
        assert_eq!(r2.candidates[0].surface, "硯");

        let r_purge = sess.handle_key(&mut engine, None, &KeyEvent::char_key('X'));
        assert!(r_purge.aux_up.contains("削除"));
    }

    #[test]
    fn meltype_bilingual_shift_mode_and_dynamic_numeric_and_completion() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig {
            enable_dynamic_completion: true,
            enable_bilingual_shift: true,
            ..Default::default()
        });

        // `Shift+V` `s` preserves uppercase first letter `▽Vs` (NOT dropping `v` -> `▽s`),
        // and `Space` offers `VS`, `Vs`, `vs`; BS recovers `▽v`!
        let r_v = sess.handle_key(&mut engine, None, &KeyEvent::char_key('V'));
        assert_eq!(r_v.preedit[0].text, "▽v");
        let r_vs = sess.handle_key(&mut engine, None, &KeyEvent::char_key('s'));
        assert_eq!(r_vs.preedit[0].text, "▽Vs");
        let r_vs_sp = sess.handle_key(&mut engine, None, &KeyEvent::special(keysym::SPACE));
        assert_eq!(r_vs_sp.candidates[0].surface, "VS");
        assert!(r_vs_sp.candidates.iter().any(|c| c.surface == "vs"));
        sess.reset();

        // `Shift+H` `ello` + Space -> `Hello` #1, `hello` #2!
        let mut k_hi: Vec<KeyEvent> = "Hello".chars().map(KeyEvent::char_key).collect();
        k_hi.push(KeyEvent::special(keysym::SPACE));
        let (_, r_hi) = type_keys(&mut sess, &mut engine, &k_hi);
        assert_eq!(r_hi.candidates[0].surface, "Hello");
        assert_eq!(r_hi.candidates[1].surface, "hello");
        sess.reset();

        // Sticky shift `;hello` + Space -> `hello` #1, `Hello` #2!
        let mut k_lo = vec![KeyEvent::char_key(';')];
        k_lo.extend("hello".chars().map(KeyEvent::char_key));
        k_lo.push(KeyEvent::special(keysym::SPACE));
        let (_, r_lo) = type_keys(&mut sess, &mut engine, &k_lo);
        assert_eq!(r_lo.candidates[0].surface, "hello");
        assert_eq!(r_lo.candidates[1].surface, "Hello");
        sess.reset();

        // Typing typo `▽Ks` -> BS recovers `▽k` -> `a` becomes `▽か`!
        sess.handle_key(&mut engine, None, &KeyEvent::char_key('K'));
        let r_ks = sess.handle_key(&mut engine, None, &KeyEvent::char_key('s'));
        assert_eq!(r_ks.preedit[0].text, "▽Ks");
        let r_k = sess.handle_key(&mut engine, None, &KeyEvent::special(keysym::BACKSPACE));
        assert_eq!(r_k.preedit[0].text, "▽k");
        let r_ka = sess.handle_key(&mut engine, None, &KeyEvent::char_key('a'));
        assert_eq!(r_ka.preedit[0].text, "▽か");
        sess.reset();

        // Meltype bilingual Shift mode: `Shift+G` `oogle` + Space -> `Google` #1!
        let mut k_en: Vec<KeyEvent> = "Google".chars().map(KeyEvent::char_key).collect();
        k_en.push(KeyEvent::special(keysym::SPACE));
        let (_, r_en) = type_keys(&mut sess, &mut engine, &k_en);
        assert_eq!(r_en.candidates[0].surface, "Google");
        sess.reset();

        // CamelCase in Shift mode: `TypeScript` -> `TypeScript` #1!
        let mut k_ts: Vec<KeyEvent> = "TypeScript".chars().map(KeyEvent::char_key).collect();
        k_ts.push(KeyEvent::special(keysym::SPACE));
        let (_, r_ts) = type_keys(&mut sess, &mut engine, &k_ts);
        assert_eq!(r_ts.candidates[0].surface, "TypeScript");
        sess.reset();

        // Dynamic numeric: `;2026nenn` + Space -> `2026年` #1!
        let mut k_num = vec![KeyEvent::char_key(';')];
        k_num.extend("2026nenn".chars().map(KeyEvent::char_key));
        k_num.push(KeyEvent::special(keysym::SPACE));
        let (_, r_num) = type_keys(&mut sess, &mut engine, &k_num);
        assert_eq!(r_num.candidates[0].surface, "2026年");
        sess.reset();

        // Opt-in dynamic prefix completion: `▽はつね` -> Tab completes `はつねみく`!
        let mut k_comp: Vec<KeyEvent> = "Hatune".chars().map(KeyEvent::char_key).collect();
        let (_, r_hint) = type_keys(&mut sess, &mut engine, &k_comp);
        assert!(r_hint.aux_up.contains("初音ミク"), "got aux={}", r_hint.aux_up);
        let r_tab = sess.handle_key(&mut engine, None, &KeyEvent::special(keysym::TAB));
        assert_eq!(r_tab.preedit[0].text, "▽はつねみく");
        k_comp.clear();
    }

    #[test]
    fn fullwidth_latin_and_standard_multi_bunsetsu() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig::default());

        // By default (`enable_latin_mode_switch = false`), `Shift+L` starts bilingual conversion
        // (`Linux`!) and lowercase `la` emits `ぁ` without ever trapping the user in `A`/`Ａ` mode!
        let mut k_linux: Vec<KeyEvent> = "Linux".chars().map(KeyEvent::char_key).collect();
        k_linux.push(KeyEvent::special(keysym::SPACE));
        let (_, r_lin) = type_keys(&mut sess, &mut engine, &k_linux);
        assert_eq!(r_lin.candidates[0].surface, "Linux");
        sess.reset();

        let (la_out, _) = type_keys(&mut sess, &mut engine, &[KeyEvent::char_key('l'), KeyEvent::char_key('a')]);
        assert_eq!(la_out, "ぁ");
        assert_eq!(sess.mode, InputMode::Hiragana);

        // When explicitly enabled + bound, `L` enters Fullwidth Latin mode (`Ａ`)
        sess.config.enable_latin_mode_switch = true;
        sess.keymap.set_str(Action::ModeFullwidthLatin, "L");
        let r_l = sess.handle_key(&mut engine, None, &KeyEvent::char_key('L'));
        assert_eq!(r_l.mode_label, "Ａ");
        let r_a = sess.handle_key(&mut engine, None, &KeyEvent::char_key('A'));
        assert_eq!(r_a.commit, "Ａ");
        let r_j = sess.handle_key(&mut engine, None, &KeyEvent::ctrl_char('j'));
        assert_eq!(r_j.mode_label, "あ");
    }

    #[test]
    fn fine_grained_settings_and_custom_keymap_rebinding() {
        let mut engine = test_engine();
        let mut cfg = ImeConfig::default();
        cfg.shift_action = ShiftAction::DirectAscii;
        cfg.enable_z_symbols = false;
        cfg.custom_select_chars = "qwer".to_string();
        let mut sess = ImeSession::new(cfg);

        // Shift+A commits ASCII 'A' directly when ShiftAction::DirectAscii
        let r_a = sess.handle_key(&mut engine, None, &KeyEvent::char_key('A'));
        assert_eq!(r_a.commit, "A");
        assert!(r_a.preedit.is_empty());

        // `zh` does NOT emit `←` when enable_z_symbols is false
        sess.handle_key(&mut engine, None, &KeyEvent::char_key('z'));
        let r_zh = sess.handle_key(&mut engine, None, &KeyEvent::char_key('h'));
        assert_ne!(r_zh.commit, "←");
        sess.reset();

        // ShiftAction::ToggleLatin toggles あ ⇔ A on Shift+letter
        sess.config.shift_action = ShiftAction::ToggleLatin;
        let r_tl = sess.handle_key(&mut engine, None, &KeyEvent::char_key('A'));
        assert_eq!(r_tl.mode_label, "A");
        sess.toggle_latin_mode();
        assert_eq!(sess.mode, InputMode::Hiragana);

        // Rebind Commit -> Ctrl+m, PrevCandidate -> Ctrl+p, StartConversion -> StickyShift
        sess.config.shift_action = ShiftAction::StartConversion;
        sess.keymap.set_str(Action::Commit, "Ctrl+m");
        sess.keymap.set_str(Action::PrevCandidate, "Ctrl+p");
        sess.keymap.set_str(Action::NextCandidate, "Ctrl+n");

        // Type `▽とる` + Space -> custom select labels `q`, `w`, `e`, `r`
        let mut keys: Vec<KeyEvent> = "Toru".chars().map(KeyEvent::char_key).collect();
        keys.push(KeyEvent::special(keysym::SPACE));
        let (_, r_conv) = type_keys(&mut sess, &mut engine, &keys);
        assert_eq!(r_conv.candidates[0].label, "q");
        assert_eq!(r_conv.candidates[1].label, "w");
        // Ctrl+n moves to index 1, Ctrl+p moves back to index 0, Ctrl+m commits!
        let r_next = sess.handle_key(&mut engine, None, &KeyEvent::ctrl_char('n'));
        assert_eq!(r_next.cand_cursor, 1);
        let r_prev = sess.handle_key(&mut engine, None, &KeyEvent::ctrl_char('p'));
        assert_eq!(r_prev.cand_cursor, 0);
        let r_cm = sess.handle_key(&mut engine, None, &KeyEvent::ctrl_char('m'));
        assert!(!r_cm.commit.is_empty());

        // Bilingual PreferLower policy
        sess.config.bilingual_case_policy = BilingualCasePolicy::PreferLower;
        let mut k_hi: Vec<KeyEvent> = "Hello".chars().map(KeyEvent::char_key).collect();
        k_hi.push(KeyEvent::special(keysym::SPACE));
        let (_, r_lo) = type_keys(&mut sess, &mut engine, &k_hi);
        assert_eq!(r_lo.candidates[0].surface, "hello");
    }

    #[test]
    fn english_tab_prefix_completion_and_typo_correction_work() {
        let mut engine = test_engine();
        let en_path = std::path::Path::new("/home/codeonigiri/source/suzuri/suzuri-skk/dicts/english_v1.tsv");
        if en_path.exists() {
            engine.dict.english = suzuri_skk::EnglishLexicon::load_tsv(en_path).unwrap();
        }
        let mut cfg = ImeConfig::default();
        cfg.enable_dynamic_completion = true;
        let mut sess = ImeSession::new(cfg);

        // Step 3A: English prefix completion on Tab: `▽Typs` / `▽Typesc` -> Tab -> `▽TypeScript`!
        let k_pref: Vec<KeyEvent> = "Typesc".chars().map(KeyEvent::char_key).collect();
        let (_, r_hint) = type_keys(&mut sess, &mut engine, &k_pref);
        assert!(r_hint.aux_up.contains("TypeScript"), "got aux={}", r_hint.aux_up);
        let r_tab = sess.handle_key(&mut engine, None, &KeyEvent::special(keysym::TAB));
        assert_eq!(r_tab.preedit[0].text, "▽TypeScript");
        let r_sp = sess.handle_key(&mut engine, None, &KeyEvent::special(keysym::SPACE));
        assert_eq!(r_sp.candidates[0].surface, "TypeScript");
        sess.reset();

        // Step 3B: 1-edit English typo correction (when 50k EnglishLexicon is loaded)
        if !engine.dict.english.is_empty() {
            for (typo, expected) in [("Gihub", "GitHub"), ("Pytohn", "Python"), ("Typscript", "TypeScript")] {
                let mut k: Vec<KeyEvent> = typo.chars().map(KeyEvent::char_key).collect();
                k.push(KeyEvent::special(keysym::SPACE));
                let (_, r) = type_keys(&mut sess, &mut engine, &k);
                assert_eq!(r.candidates[0].surface, expected, "typo={typo}, got={:?}", r.candidates);
                sess.reset();
            }
        }
    }

    #[test]
    fn v1_1_colloquial_particles_compound_and_retro_convert() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig::default());

        // A1: Colloquial verb + sokuon typo in `▽` mode (`Tomettyata` -> `止めちゃった`)
        let mut keys: Vec<KeyEvent> = "Tomettyata".chars().map(KeyEvent::char_key).collect();
        keys.push(KeyEvent::special(keysym::SPACE));
        let (_, r_colloq) = type_keys(&mut sess, &mut engine, &keys);
        assert_eq!(r_colloq.candidates[0].surface, "止めちゃった", "got {:?}", r_colloq.candidates);
        sess.reset();

        // A2a: Automatic trailing particle stripping (`Shashinwo` -> `写真を`, `Torukara` -> `取るから`)
        let mut k_part: Vec<KeyEvent> = "Shashinwo".chars().map(KeyEvent::char_key).collect();
        k_part.push(KeyEvent::special(keysym::SPACE));
        let (_, r_part) = type_keys(&mut sess, &mut engine, &k_part);
        assert_eq!(r_part.candidates[0].surface, "写真を", "got {:?}", r_part.candidates);
        sess.reset();

        let mut k_part2: Vec<KeyEvent> = "Torukara".chars().map(KeyEvent::char_key).collect();
        k_part2.push(KeyEvent::special(keysym::SPACE));
        let (_, r_part2) = type_keys(&mut sess, &mut engine, &k_part2);
        assert_eq!(r_part2.candidates[0].surface, "取るから", "got {:?}", r_part2.candidates);
        sess.reset();

        // A2b: Automatic 2-segment compound fallback (`Nihongonyuuryoku` -> `日本語入力`)
        let mut k_comp: Vec<KeyEvent> = "Nihongonyuuryoku".chars().map(KeyEvent::char_key).collect();
        k_comp.push(KeyEvent::special(keysym::SPACE));
        let (_, r_comp) = type_keys(&mut sess, &mut engine, &k_comp);
        assert_eq!(r_comp.candidates[0].surface, "日本語入力", "got {:?}", r_comp.candidates);
        sess.reset();

        // A3: Retroactive conversion (`Ctrl+Shift+Space`) when user forgot Shift
        let mut retro_ev = KeyEvent::special(keysym::SPACE);
        retro_ev.ctrl = true;
        retro_ev.shift = true;
        retro_ev.surrounding_left = Some("今日はしゃしん".to_string());
        let r_retro = sess.handle_key(&mut engine, None, &retro_ev);
        assert_eq!(r_retro.delete_surrounding_chars, 4);
        assert_eq!(r_retro.candidates[0].surface, "写真");
        sess.reset();

        // RetroConvert also recovers colloquial sokuon typos (`ここでとめっちゃた` -> deletes 6, converts `止めちゃった`)
        let mut retro_ev2 = KeyEvent::special(keysym::SPACE);
        retro_ev2.ctrl = true;
        retro_ev2.shift = true;
        retro_ev2.surrounding_left = Some("ここでとめっちゃた".to_string());
        let r_retro2 = sess.handle_key(&mut engine, None, &retro_ev2);
        assert_eq!(r_retro2.delete_surrounding_chars, 6);
        assert_eq!(r_retro2.candidates[0].surface, "止めちゃった");
    }

    #[test]
    fn v1_1_ja_to_en_katakana_and_semantic_convert() {
        let mut engine = test_engine();
        engine.dict.ja_en = suzuri_skk::JaEnLexicon::from_tsv_str(
            "ぎじゅつ\t\ttechnology|technique|engineering\nてくのろじー\ttechnology\t\n",
        );
        let mut sess = ImeSession::new(ImeConfig::default());

        // Layer K: `▽てくのろじー` + Space surfaces `technology` & `Technology` cleanly behind katakana
        let mut k_tech: Vec<KeyEvent> = "Tekunoroji-".chars().map(KeyEvent::char_key).collect();
        k_tech.push(KeyEvent::special(keysym::SPACE));
        let (_, r_k) = type_keys(&mut sess, &mut engine, &k_tech);
        let surfs: Vec<&str> = r_k.candidates.iter().map(|c| c.surface.as_str()).collect();
        assert!(surfs.contains(&"technology"), "got {surfs:?}");
        assert!(surfs.contains(&"Technology"), "got {surfs:?}");
        sess.reset();

        // Layer M: `▽ぎじゅつ` + Ctrl+e translates directly to `technology`, `technique`, `engineering`
        let mut k_sem: Vec<KeyEvent> = "Gijutsu".chars().map(KeyEvent::char_key).collect();
        k_sem.push(KeyEvent::ctrl_char('e'));
        let (_, r_m) = type_keys(&mut sess, &mut engine, &k_sem);
        assert_eq!(r_m.candidates[0].surface, "technology", "got {:?}", r_m.candidates);
        assert!(
            r_m.candidates.iter().any(|c| c.surface == "technique"),
            "got {:?}",
            r_m.candidates
        );
        sess.reset();

        // Also works when switching mid-conversion (`▽ぎじゅつ` + Space -> `Ctrl+e`)
        let mut k_sw: Vec<KeyEvent> = "Gijutsu".chars().map(KeyEvent::char_key).collect();
        k_sw.push(KeyEvent::special(keysym::SPACE));
        k_sw.push(KeyEvent::ctrl_char('e'));
        let (_, r_sw) = type_keys(&mut sess, &mut engine, &k_sw);
        assert_eq!(r_sw.candidates[0].surface, "technology", "got {:?}", r_sw.candidates);
    }

    #[test]
    fn v1_2_emoji_and_kaomoji_auto_abbrev_and_picker() {
        let mut engine = test_engine();
        engine.dict.emoji = suzuri_skk::EmojiLexicon::from_tsv_str(
            "fire\t🔥;fire\t\nrocket\t🚀;rocket\t\nshrug\t🤷;お手上げ\t¯\\_(ツ)_/¯\nえがお\t😊;笑顔|😄;にっこり\t(´∀｀)|(^_^)\nかおもじ\t\t(´∀｀)|(；ω；)\nしゃしん\t📸;写真|📷;カメラ\t\n",
        );
        let mut sess = ImeSession::new(ImeConfig::default());

        // 1. Auto emoji behind Japanese #1 (`▽しゃしん` -> `写真` #1, `📸` in candidates!)
        let mut k_sh: Vec<KeyEvent> = "Shashin".chars().map(KeyEvent::char_key).collect();
        k_sh.push(KeyEvent::special(keysym::SPACE));
        let (_, r_sh) = type_keys(&mut sess, &mut engine, &k_sh);
        assert_eq!(r_sh.candidates[0].surface, "写真");
        assert!(
            r_sh.candidates.iter().any(|c| c.surface == "📸"),
            "got {:?}",
            r_sh.candidates
        );
        sess.reset();

        // 2. Dedicated trigger `▽かおもじ` + Space lists kaomoji right away!
        let mut k_km: Vec<KeyEvent> = "Kaomoji".chars().map(KeyEvent::char_key).collect();
        k_km.push(KeyEvent::special(keysym::SPACE));
        let (_, r_km) = type_keys(&mut sess, &mut engine, &k_km);
        assert!(
            r_km.candidates.iter().any(|c| c.surface == "(´∀｀)"),
            "got {:?}",
            r_km.candidates
        );
        sess.reset();

        // 3. Abbrev shortcode `/fire` + Space -> `🔥`, `/shrug` + Space -> `🤷` & `¯\_(ツ)_/¯`
        let mut k_ab: Vec<KeyEvent> = "/fire".chars().map(KeyEvent::char_key).collect();
        k_ab.push(KeyEvent::special(keysym::SPACE));
        let (_, r_ab) = type_keys(&mut sess, &mut engine, &k_ab);
        assert_eq!(r_ab.candidates[0].surface, "🔥", "got {:?}", r_ab.candidates);
        sess.reset();

        // 4. Dedicated picker `Ctrl+Shift+E` on Japanese reading (`▽えがお`) AND English prefix (`▽Rock`)!
        let mut k_ep: Vec<KeyEvent> = "Egao".chars().map(KeyEvent::char_key).collect();
        let mut ctrl_shift_e = KeyEvent::ctrl_char('E');
        ctrl_shift_e.shift = true;
        k_ep.push(ctrl_shift_e.clone());
        let (_, r_ep) = type_keys(&mut sess, &mut engine, &k_ep);
        assert_eq!(r_ep.candidates[0].surface, "😊", "got {:?}", r_ep.candidates);
        assert!(
            r_ep.candidates.iter().any(|c| c.surface == "(´∀｀)"),
            "got {:?}",
            r_ep.candidates
        );
        sess.reset();

        let mut k_pref: Vec<KeyEvent> = "Rock".chars().map(KeyEvent::char_key).collect();
        k_pref.push(ctrl_shift_e);
        let (_, r_pref) = type_keys(&mut sess, &mut engine, &k_pref);
        assert_eq!(r_pref.candidates[0].surface, "🚀", "got {:?}", r_pref.candidates);
    }
}
