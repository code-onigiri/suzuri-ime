//! `suzuri-server`: Low-latency Unix-socket daemon for `suzuri-ime` / `fcitx5-suzuri`.
//!
//! Loads the `suzuri-skk` dictionary + N-gram + Colloc + Ruri-v3 Semantic table + Neural Reranker
//! ONCE in memory (~350 ms startup with `.szdk`), then serves persistent Unix-socket connections
//! from Fcitx5 (or CLI/editor clients) with sub-millisecond end-to-end RTT.

mod protocol;

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use suzuri_ime_core::{
    ImeConfig, ImeSession, InputStyle, UserDictStore, default_user_dict_path,
};
use suzuri_skk::{EngineConfig, NeuralReranker, SkkDict, SuzuriSkkEngine};

use crate::protocol::{Request, encode_error, encode_response, parse_request};

struct ServerState {
    engine: SuzuriSkkEngine,
    user_dict: UserDictStore,
    default_config: ImeConfig,
    sessions: HashMap<u64, ImeSession>,
}

impl ServerState {
    fn session_mut(&mut self, sid: u64) -> &mut ImeSession {
        let cfg = self.default_config.clone();
        self.sessions
            .entry(sid)
            .or_insert_with(|| ImeSession::new(cfg))
    }

    fn handle_request(&mut self, req: Request) -> String {
        let t0 = Instant::now();
        match req {
            Request::Ping => {
                format!(
                    "{{\"ok\":true,\"pong\":true,\"sessions\":{},\"dict_mb\":{:.1}}}",
                    self.sessions.len(),
                    self.engine.dict.estimated_memory_bytes() as f64 / (1024.0 * 1024.0)
                )
            }
            Request::Key { sid, event } => {
                let default_cfg = self.default_config.clone();
                let sess = self
                    .sessions
                    .entry(sid)
                    .or_insert_with(|| ImeSession::new(default_cfg));
                let resp = sess.handle_key(&mut self.engine, Some(&mut self.user_dict), &event);
                encode_response(&resp, t0.elapsed().as_micros() as u64)
            }
            Request::Select { sid, index } => {
                let default_cfg = self.default_config.clone();
                let sess = self
                    .sessions
                    .entry(sid)
                    .or_insert_with(|| ImeSession::new(default_cfg));
                let resp = sess.select_candidate_on_page(&mut self.engine, index);
                encode_response(&resp, t0.elapsed().as_micros() as u64)
            }
            Request::FocusIn { sid, surrounding } => {
                self.engine.history.reset_document();
                let sess = self.session_mut(sid);
                sess.focus_in(surrounding.as_deref());
                format!(
                    "{{\"ok\":true,\"mode_label\":\"{}\"}}",
                    sess.mode_label()
                )
            }
            Request::FocusOut { sid } => {
                if let Some(sess) = self.sessions.get_mut(&sid) {
                    sess.focus_out();
                }
                "{\"ok\":true}".to_string()
            }
            Request::Reset { sid } => {
                if let Some(sess) = self.sessions.get_mut(&sid) {
                    sess.reset();
                }
                "{\"ok\":true}".to_string()
            }
            Request::Close { sid } => {
                self.sessions.remove(&sid);
                "{\"ok\":true}".to_string()
            }
            Request::Config {
                sid,
                style,
                sticky_shift,
                page_size,
                show_annotations,
            } => {
                if let Some(st) = style {
                    self.default_config.style = st;
                }
                if let Some(ss) = sticky_shift {
                    self.default_config.sticky_shift = ss;
                }
                if let Some(ps) = page_size {
                    self.default_config.page_size = ps.clamp(1, 9);
                }
                if let Some(sa) = show_annotations {
                    self.default_config.show_annotations = sa;
                }
                if let Some(target_sid) = sid {
                    let sess = self.session_mut(target_sid);
                    if let Some(st) = style {
                        sess.set_style(st);
                    }
                    if let Some(ss) = sticky_shift {
                        sess.config.sticky_shift = ss;
                    }
                    if let Some(ps) = page_size {
                        sess.config.page_size = ps.clamp(1, 9);
                    }
                    if let Some(sa) = show_annotations {
                        sess.config.show_annotations = sa;
                    }
                    format!(
                        "{{\"ok\":true,\"mode_label\":\"{}\"}}",
                        sess.mode_label()
                    )
                } else {
                    for sess in self.sessions.values_mut() {
                        if let Some(st) = style {
                            sess.set_style(st);
                        }
                        if let Some(ss) = sticky_shift {
                            sess.config.sticky_shift = ss;
                        }
                        if let Some(ps) = page_size {
                            sess.config.page_size = ps.clamp(1, 9);
                        }
                        if let Some(sa) = show_annotations {
                            sess.config.show_annotations = sa;
                        }
                    }
                    "{\"ok\":true}".to_string()
                }
            }
            Request::SetMode { sid, mode } => {
                let sess = self.session_mut(sid);
                sess.set_mode(mode);
                format!(
                    "{{\"ok\":true,\"mode_label\":\"{}\"}}",
                    sess.mode_label()
                )
            }
        }
    }
}

fn default_socket_path() -> PathBuf {
    if let Ok(s) = env::var("SUZURI_IME_SOCKET") {
        if !s.is_empty() {
            return PathBuf::from(s);
        }
    }
    if let Ok(rt) = env::var("XDG_RUNTIME_DIR") {
        if !rt.is_empty() {
            return PathBuf::from(rt).join("suzuri-ime.sock");
        }
    }
    PathBuf::from("/tmp/suzuri-ime.sock")
}

fn first_existing(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| p.exists()).cloned()
}

fn search_roots(explicit_data_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(d) = explicit_data_dir {
        roots.push(d.to_path_buf());
    }
    if let Ok(d) = env::var("SUZURI_DATA_DIR") {
        if !d.is_empty() {
            roots.push(PathBuf::from(d));
        }
    }
    if let Ok(xdg) = env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            roots.push(PathBuf::from(xdg).join("suzuri-ime"));
        }
    }
    if let Ok(home) = env::var("HOME") {
        if !home.is_empty() {
            roots.push(PathBuf::from(&home).join(".local/share/suzuri-ime"));
        }
    }
    // Development workspace fallbacks (relative to cwd and executable)
    if let Ok(cwd) = env::current_dir() {
        roots.push(cwd.clone());
        roots.push(cwd.join("../suzuri-skk"));
        roots.push(cwd.join("suzuri-skk"));
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.join("../share/suzuri-ime"));
            roots.push(dir.join("../../../../suzuri-skk"));
        }
    }
    roots.push(PathBuf::from("/usr/share/suzuri-ime"));
    roots
}

fn resolve_artifact(roots: &[PathBuf], rels: &[&str]) -> Option<PathBuf> {
    let mut cands = Vec::new();
    // Priority-first: check higher-priority filename (e.g. merged_v8_modern.szdk) across all roots
    // before falling back to older filenames (e.g. merged_v7.utf8.skk).
    for rel in rels {
        for r in roots {
            cands.push(r.join(rel));
        }
    }
    first_existing(&cands)
}

fn handle_client(stream: UnixStream, state: Arc<Mutex<ServerState>>) {
    let Ok(read_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_stream);
    let mut writer = stream;
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break, // EOF
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let reply = match parse_request(trimmed) {
                    Ok(req) => {
                        let mut guard = state.lock().unwrap();
                        guard.handle_request(req)
                    }
                    Err(e) => encode_error(&e),
                };
                if writer.write_all(reply.as_bytes()).is_err()
                    || writer.write_all(b"\n").is_err()
                    || writer.flush().is_err()
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

fn main() {
    let mut socket_path = default_socket_path();
    let mut data_dir: Option<PathBuf> = None;
    let mut dict_override: Option<PathBuf> = None;
    let mut model_override: Option<PathBuf> = None;
    let mut freq_override: Option<PathBuf> = None;
    let mut colloc_override: Option<PathBuf> = None;
    let mut sem_override: Option<PathBuf> = None;
    let mut user_dict_path = default_user_dict_path();
    let mut default_style = InputStyle::SkkHybrid;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket_path = PathBuf::from(args.next().expect("--socket needs path")),
            "--data-dir" => data_dir = Some(PathBuf::from(args.next().expect("--data-dir needs path"))),
            "--dict" => dict_override = Some(PathBuf::from(args.next().expect("--dict needs path"))),
            "--model" => model_override = Some(PathBuf::from(args.next().expect("--model needs path"))),
            "--freq" => freq_override = Some(PathBuf::from(args.next().expect("--freq needs path"))),
            "--colloc" => colloc_override = Some(PathBuf::from(args.next().expect("--colloc needs path"))),
            "--sem" => sem_override = Some(PathBuf::from(args.next().expect("--sem needs path"))),
            "--user-dict" => user_dict_path = PathBuf::from(args.next().expect("--user-dict needs path")),
            "--style" => {
                let v = args.next().expect("--style needs value");
                default_style = match v.as_str() {
                    "standard" | "std" => InputStyle::Standard,
                    _ => InputStyle::SkkHybrid,
                };
            }
            "--help" | "-h" => {
                eprintln!(
                    "suzuri-server [--socket PATH] [--data-dir DIR] [--dict PATH] [--model PATH] [--freq PATH] [--colloc PATH] [--sem PATH] [--user-dict PATH] [--style skk_hybrid|standard]"
                );
                return;
            }
            other => eprintln!("Warning: unknown arg {other}"),
        }
    }

    let t0 = Instant::now();
    let roots = search_roots(data_dir.as_deref());

    let dict_path = dict_override
        .or_else(|| {
            resolve_artifact(
                &roots,
                &[
                    "dicts/merged_v8_modern.szdk",
                    "merged_v8_modern.szdk",
                    "dicts/merged_v8_modern.utf8.skk",
                    "merged_v8_modern.utf8.skk",
                    "../suzuri-nn/artifacts/skk_dicts/merged_v7.utf8.skk",
                ],
            )
        })
        .expect("Could not locate SKK dictionary (pass --dict or set SUZURI_DATA_DIR)");

    let freq_path = freq_override.or_else(|| {
        resolve_artifact(
            &roots,
            &[
                "ngram_v7.szng",
                "artifacts/ngram_v7.szng",
                "../suzuri-nn/artifacts/v7/ngram_v7.szng",
            ],
        )
    });
    let colloc_path = colloc_override.or_else(|| {
        resolve_artifact(
            &roots,
            &[
                "colloc_v3.szcl",
                "artifacts/colloc_v3.szcl",
                "colloc_v2.szcl",
                "artifacts/colloc_v2.szcl",
            ],
        )
    });
    let sem_path = sem_override.or_else(|| {
        resolve_artifact(
            &roots,
            &["sem_ruri_v1.szsm", "artifacts/sem_ruri_v1.szsm"],
        )
    });
    let model_path = model_override.or_else(|| {
        resolve_artifact(
            &roots,
            &[
                "skk_reranker_v9.szsk",
                "artifacts/skk_reranker_v9.szsk",
                "skk_reranker_v7.szsk",
                "artifacts/skk_reranker_v7.szsk",
            ],
        )
    });

    let mut dict = SkkDict::load_auto(&dict_path)
        .unwrap_or_else(|e| panic!("failed to load dict {:?}: {e}", dict_path));
    eprintln!(
        "[suzuri-server] Loaded dict {:?} ({:.1} MB)",
        dict_path,
        dict.estimated_memory_bytes() as f64 / (1024.0 * 1024.0)
    );

    if let Some(ref p) = freq_path {
        if let Ok(n) = dict.load_freq_szng(p) {
            eprintln!("[suzuri-server] Loaded freq {:?} ({} unigrams)", p, n);
        }
    }
    if let Some(ref p) = colloc_path {
        if let Ok(n) = dict.load_colloc_szcl(p) {
            eprintln!("[suzuri-server] Loaded colloc {:?} ({} pairs)", p, n);
        }
    }
    if let Some(ref p) = sem_path {
        if let Ok(n) = dict.load_sem_szsm(p) {
            eprintln!("[suzuri-server] Loaded sem {:?} ({} terms)", p, n);
        }
    }

    let user_dict = UserDictStore::load(user_dict_path.clone(), &mut dict);
    eprintln!("[suzuri-server] User dict: {:?}", user_dict.path());

    let model = model_path.as_ref().and_then(|p| match NeuralReranker::load(p) {
        Ok(m) => {
            eprintln!("[suzuri-server] Loaded model {:?}", p);
            Some(m)
        }
        Err(e) => {
            eprintln!("[suzuri-server] Warning: failed to load model {:?}: {e}", p);
            None
        }
    });

    let engine_cfg = EngineConfig {
        w_mru: 0.20,
        w_doc_repeat: 0.25,
        ..EngineConfig::default()
    };
    let engine = SuzuriSkkEngine::new(dict, model, engine_cfg);
    eprintln!(
        "[suzuri-server] Engine ready in {:.1} ms",
        t0.elapsed().as_secs_f64() * 1000.0
    );

    if let Some(parent) = socket_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    if socket_path.exists() {
        let _ = fs::remove_file(&socket_path);
    }

    let listener = UnixListener::bind(&socket_path)
        .unwrap_or_else(|e| panic!("failed to bind Unix socket {:?}: {e}", socket_path));
    let _ = fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600));
    eprintln!("[suzuri-server] Listening on {:?}", socket_path);

    let state = Arc::new(Mutex::new(ServerState {
        engine,
        user_dict,
        default_config: ImeConfig {
            style: default_style,
            ..Default::default()
        },
        sessions: HashMap::new(),
    }));

    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                let st = Arc::clone(&state);
                thread::spawn(move || handle_client(s, st));
            }
            Err(e) => {
                eprintln!("[suzuri-server] accept error: {e}");
            }
        }
    }
}
