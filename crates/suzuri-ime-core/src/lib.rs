//! `suzuri-ime-core`: OS-agnostic Pure-Rust IME state machine powered by `suzuri-skk`.

pub mod romaji;
pub mod segment;
pub mod state;
pub mod user_dict;

pub use romaji::{RomajiBuffer, ascii_to_fullwidth, hira_to_kata, kata_to_hira};
pub use state::{
    CandidateView, ImeConfig, ImeResponse, ImeSession, InputMode, InputStyle, KeyEvent,
    PreeditSpan, PreeditStyle, keysym,
};
pub use user_dict::{UserDictStore, default_user_dict_path};

#[cfg(test)]
mod tests {
    use super::*;
    use suzuri_skk::{EngineConfig, SkkDict, SuzuriSkkEngine};

    fn test_engine() -> SuzuriSkkEngine {
        let skk = "\
;; okuri-ari entries.
とr /取/撮/採/
かw /変/代/替/
;; okuri-nasi entries.
しゃしん /写真/
かんじ /漢字/感じ/
こうせい /校正/構成/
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
    fn skk_hybrid_implicit_okuri_and_explicit_okuri() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig {
            style: InputStyle::SkkHybrid,
            ..Default::default()
        });

        // Direct hiragana: "しゃしんを"
        // Actually use Shift+S for ▽しゃしん -> Space -> Enter, then direct `wo`, then Shift+T `oru` -> Space (implicit okuri!)
        let mut keys = Vec::new();
        for ch in "Syasin".chars() {
            keys.push(KeyEvent::char_key(ch));
        }
        keys.push(KeyEvent::special(keysym::SPACE));
        // Auto-commit on next lowercase key `wo`!
        keys.push(KeyEvent::char_key('w'));
        keys.push(KeyEvent::char_key('o'));
        // Implicit okuri: Shift+T -> `oru` -> Space -> finds 取る/撮る/採る!
        for ch in "Toru".chars() {
            keys.push(KeyEvent::char_key(ch));
        }
        keys.push(KeyEvent::special(keysym::SPACE));

        let (committed, last) = type_keys(&mut sess, &mut engine, &keys);
        assert_eq!(committed, "写真を");
        let cands: Vec<&str> = last.candidates.iter().map(|c| c.surface.as_str()).collect();
        assert!(cands.contains(&"取る"), "expected 取る in {:?}", cands);
        assert!(cands.contains(&"撮る"), "expected 撮る in {:?}", cands);
        assert!(cands.contains(&"採る"), "expected 採る in {:?}", cands);

        // Select #2 (`撮る`) via '2' key
        let resp = sess.handle_key(&mut engine, None, &KeyEvent::char_key('2'));
        assert_eq!(resp.commit, cands[1]);
    }

    #[test]
    fn skk_hybrid_sticky_shift_and_abbrev() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig::default());

        // Sticky shift `;` + `kanzi` + Space + Enter
        let mut keys = vec![KeyEvent::char_key(';')];
        for ch in "kanzi".chars() {
            keys.push(KeyEvent::char_key(ch));
        }
        keys.push(KeyEvent::special(keysym::SPACE));
        keys.push(KeyEvent::special(keysym::RETURN));
        let (committed, _) = type_keys(&mut sess, &mut engine, &keys);
        assert_eq!(committed, "漢字");

        // Abbrev `/ai` + Space + Enter
        let mut keys2 = vec![
            KeyEvent::char_key('/'),
            KeyEvent::char_key('a'),
            KeyEvent::char_key('i'),
            KeyEvent::special(keysym::SPACE),
            KeyEvent::special(keysym::RETURN),
        ];
        let (committed2, _) = type_keys(&mut sess, &mut engine, &keys2);
        assert_eq!(committed2, "AI");
        keys2.clear();
    }

    #[test]
    fn standard_mode_multi_bunsetsu_and_resize() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig {
            style: InputStyle::Standard,
            ..Default::default()
        });

        // Type `syasinwotoru` without any Shift, then Space -> segments into `写真` | `を` | `取る`
        let mut keys: Vec<KeyEvent> = "syasinwotoru"
            .chars()
            .map(KeyEvent::char_key)
            .collect();
        keys.push(KeyEvent::special(keysym::SPACE));
        let (committed, last) = type_keys(&mut sess, &mut engine, &keys);
        assert_eq!(committed, "");
        let joined: String = last.preedit.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(joined, "写真を取る");
        assert_eq!(last.preedit.len(), 3);

        // Enter commits all segments
        let resp = sess.handle_key(&mut engine, None, &KeyEvent::special(keysym::RETURN));
        assert_eq!(resp.commit, "写真を取る");
    }

    #[test]
    fn runtime_toggle_between_skk_hybrid_and_standard() {
        let mut engine = test_engine();
        let mut sess = ImeSession::new(ImeConfig::default());
        assert_eq!(sess.config.style, InputStyle::SkkHybrid);
        assert_eq!(sess.mode_label(), "あ");

        let mut toggle = KeyEvent::ctrl_char('M');
        toggle.shift = true;
        let resp = sess.handle_key(&mut engine, None, &toggle);
        assert!(resp.handled);
        assert_eq!(sess.config.style, InputStyle::Standard);
        assert_eq!(resp.mode_label, "あ[常]");
    }
}
