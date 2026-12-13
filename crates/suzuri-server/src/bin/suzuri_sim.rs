//! Interactive / scripted CLI simulator for `suzuri-ime-core` + `suzuri-skk`.
//!
//! Lets you type simulated keystroke sequences (including `<Space>`, `<Enter>`, `<Esc>`,
//! `<BS>`, `<Left>`, `<Right>`, `<S-Left>`, `<S-Right>`, `<C-M>` style toggle) from stdin
//! to inspect preedit, candidate list, commits, and latency in real time!

use std::env;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use suzuri_ime_core::{ImeConfig, ImeSession, InputStyle, KeyEvent, keysym};
use suzuri_skk::{EngineConfig, NeuralReranker, SkkDict, SuzuriSkkEngine};

fn parse_script_line(line: &str) -> Vec<KeyEvent> {
    let mut out = Vec::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '<' {
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '>') {
                let token: String = chars[i + 1..i + 1 + rel_end].iter().collect();
                let ev = match token.as_str() {
                    "Space" | "SP" => Some(KeyEvent::special(keysym::SPACE)),
                    "Enter" | "CR" | "Ret" => Some(KeyEvent::special(keysym::RETURN)),
                    "Esc" => Some(KeyEvent::special(keysym::ESCAPE)),
                    "BS" => Some(KeyEvent::special(keysym::BACKSPACE)),
                    "Tab" => Some(KeyEvent::special(keysym::TAB)),
                    "Left" => Some(KeyEvent::special(keysym::LEFT)),
                    "Right" => Some(KeyEvent::special(keysym::RIGHT)),
                    "Up" => Some(KeyEvent::special(keysym::UP)),
                    "Down" => Some(KeyEvent::special(keysym::DOWN)),
                    "S-Left" => {
                        let mut e = KeyEvent::special(keysym::LEFT);
                        e.shift = true;
                        Some(e)
                    }
                    "S-Right" => {
                        let mut e = KeyEvent::special(keysym::RIGHT);
                        e.shift = true;
                        Some(e)
                    }
                    "C-S-M" => {
                        let mut e = KeyEvent::ctrl_char('M');
                        e.shift = true;
                        Some(e)
                    }
                    "C-j" => Some(KeyEvent::ctrl_char('j')),
                    "C-g" => Some(KeyEvent::ctrl_char('g')),
                    _ => None,
                };
                if let Some(e) = ev {
                    out.push(e);
                    i += rel_end + 2;
                    continue;
                }
            }
        }
        out.push(KeyEvent::char_key(chars[i]));
        i += 1;
    }
    out
}

fn main() {
    let mut style = InputStyle::SkkHybrid;
    let mut dict_path = PathBuf::from("../suzuri-skk/dicts/merged_v8_modern.szdk");
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--standard" => style = InputStyle::Standard,
            "--dict" => dict_path = PathBuf::from(args.next().unwrap()),
            _ => {}
        }
    }

    let mut dict = SkkDict::load_auto(&dict_path).expect("load dict");
    let _ = dict.load_freq_szng(Path::new("../suzuri-nn/artifacts/v7/ngram_v7.szng"));
    if dict.load_colloc_szcl(Path::new("../suzuri-skk/artifacts/colloc_v4.szcl")).is_err() {
        let _ = dict.load_colloc_szcl(Path::new("../suzuri-skk/artifacts/colloc_v3.szcl"));
    }
    let _ = dict.load_sem_szsm(Path::new("../suzuri-skk/artifacts/sem_ruri_v1.szsm"));
    if let Ok(en) = suzuri_skk::EnglishLexicon::load_tsv(Path::new("../suzuri-skk/dicts/english_v1.tsv")) {
        dict.english = en;
    }
    let model = NeuralReranker::load(Path::new("../suzuri-skk/artifacts/skk_reranker_v10.szsk"))
        .or_else(|_| NeuralReranker::load(Path::new("../suzuri-skk/artifacts/skk_reranker_v9.szsk")))
        .ok();
    let mut engine = SuzuriSkkEngine::new(dict, model, EngineConfig::default());
    let mut sess = ImeSession::new(ImeConfig {
        style,
        ..Default::default()
    });

    println!("suzuri-sim ready (style={:?}). Type key scripts like: Syasin<Space>woToru<Space><Enter>", style);
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut doc = String::new();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line == ":quit" {
            break;
        }
        if line == ":clear" {
            doc.clear();
            sess.reset();
            println!("[cleared]");
            continue;
        }
        let events = parse_script_line(&line);
        let t0 = Instant::now();
        let mut last = None;
        for ev in &events {
            let r = sess.handle_key(&mut engine, None, ev);
            doc.push_str(&r.commit);
            last = Some(r);
        }
        let elapsed_us = t0.elapsed().as_micros();
        if let Some(r) = last {
            let pre: String = r.preedit.iter().map(|p| p.text.as_str()).collect();
            let cands: Vec<String> = r
                .candidates
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    if i == r.cand_cursor {
                        format!("[{}:{}]", c.label, c.surface)
                    } else {
                        format!("{}:{}", c.label, c.surface)
                    }
                })
                .collect();
            println!(
                "[{}] doc=\"{}\" | preedit=\"{}\" | cands={} | {} us",
                r.mode_label,
                doc,
                pre,
                cands.join(" "),
                elapsed_us
            );
            let _ = stdout.flush();
        }
    }
}
