//! `suzuri-server`: Low-latency Unix-socket daemon for `suzuri-ime` / `fcitx5-suzuri`.

mod debug_log;
mod protocol;
mod review_log;

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MAX_ACTIVE_CLIENTS: usize = 32;
const MAX_LINE_BYTES: usize = 64 * 1024;
const MAX_SESSIONS: usize = 256;

#[cfg(target_os = "linux")]
#[repr(C)]
struct LinuxUcred {
    pid: i32,
    uid: u32,
    gid: u32,
}

unsafe extern "C" {
    fn getuid() -> u32;
    fn umask(mask: u32) -> u32;
    #[cfg(target_os = "linux")]
    fn getsockopt(
        sockfd: i32,
        level: i32,
        optname: i32,
        optval: *mut std::ffi::c_void,
        optlen: *mut u32,
    ) -> i32;
}

fn current_uid() -> u32 {
    unsafe { getuid() }
}

#[cfg(target_os = "linux")]
fn verify_peer_uid(stream: &UnixStream, expected_uid: u32) -> bool {
    const SOL_SOCKET: i32 = 1;
    const SO_PEERCRED: i32 = 17;
    let mut cred = LinuxUcred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut len = std::mem::size_of::<LinuxUcred>() as u32;
    let rc = unsafe {
        getsockopt(
            stream.as_raw_fd(),
            SOL_SOCKET,
            SO_PEERCRED,
            (&mut cred as *mut LinuxUcred).cast(),
            &mut len,
        )
    };
    rc == 0 && len as usize == std::mem::size_of::<LinuxUcred>() && cred.uid == expected_uid
}

#[cfg(not(target_os = "linux"))]
fn verify_peer_uid(_stream: &UnixStream, _expected_uid: u32) -> bool {
    true
}

struct ClientSlotGuard {
    counter: Arc<AtomicUsize>,
}

impl Drop for ClientSlotGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

fn read_line_limited(
    reader: &mut BufReader<UnixStream>,
    out: &mut String,
    max_bytes: usize,
) -> std::io::Result<Option<usize>> {
    out.clear();
    let mut buf: Vec<u8> = Vec::with_capacity(256);
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(Some(0));
            }
            break;
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let take = nl_pos + 1;
            if buf.len() + take > max_bytes {
                reader.consume(take);
                return Ok(None);
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            break;
        }
        if buf.len() + available.len() > max_bytes {
            return Ok(None);
        }
        let len = available.len();
        buf.extend_from_slice(available);
        reader.consume(len);
    }
    let s = String::from_utf8(buf)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid utf-8"))?;
    let n = s.len();
    *out = s;
    Ok(Some(n))
}

use suzuri_ime_core::{
    HistoryStore, ImeConfig, ImeSession, InputStyle, KeyMap, UserDictStore,
    default_custom_romaji_path, default_history_path, default_keymap_path, default_user_dict_path,
};
use suzuri_skk::{EngineConfig, NeuralReranker, SkkDict, SuzuriSkkEngine};

use crate::protocol::{ConfigPatch, Request, encode_error, encode_response, parse_request};
use debug_log::{DebugLog, Input, InputEvent};

struct ServerState {
    engine: SuzuriSkkEngine,
    user_dict: UserDictStore,
    history_store: HistoryStore,
    custom_romaji_path: PathBuf,
    custom_romaji_rules: Vec<(String, String)>,
    keymap_path: PathBuf,
    keymap: KeyMap,
    default_config: ImeConfig,
    sessions: HashMap<u64, ImeSession>,
    sensitive_sessions: HashSet<u64>,
    debug_log: DebugLog,
    debug_log_forced: bool,
}

impl ServerState {
    fn new_session(&self) -> ImeSession {
        let mut s = ImeSession::new(self.default_config.clone());
        s.romaji_rules.custom = self.custom_romaji_rules.clone();
        s.keymap = self.keymap.clone();
        s
    }

    fn session_mut(&mut self, sid: u64) -> &mut ImeSession {
        self.ensure_session(sid);
        self.sessions.get_mut(&sid).unwrap()
    }

    fn ensure_session(&mut self, sid: u64) {
        if !self.sessions.contains_key(&sid) {
            if self.sessions.len() >= MAX_SESSIONS {
                if let Some(&evict_id) = self.sessions.keys().next() {
                    self.sessions.remove(&evict_id);
                }
            }
            let s = self.new_session();
            self.sessions.insert(sid, s);
        }
    }

    fn log_marker(&mut self, sid: u64, op: &str) {
        if !self.sensitive_sessions.contains(&sid) {
            self.debug_log.marker(sid, op);
        }
    }

    fn apply_patch_to_config(cfg: &mut ImeConfig, p: &ConfigPatch) {
        if let Some(v) = p.style { cfg.style = v; }
        if let Some(v) = p.initial_mode { cfg.initial_mode = v; }
        if let Some(v) = p.shift_action { cfg.shift_action = v; }
        if let Some(v) = p.sticky_shift { cfg.sticky_shift = v; }
        if let Some(v) = p.allow_implicit_okuri { cfg.allow_implicit_okuri = v; }
        if let Some(v) = p.allow_explicit_okuri { cfg.allow_explicit_okuri = v; }
        if let Some(v) = p.skk_auto_commit { cfg.skk_auto_commit = v; }
        if let Some(v) = p.enter_sends_newline { cfg.enter_sends_newline = v; }
        if let Some(v) = p.space_cycles_to_register { cfg.space_cycles_to_register = v; }
        if let Some(v) = p.show_skk_markers { cfg.show_skk_markers = v; }
        if let Some(v) = p.page_size { cfg.page_size = v.clamp(1, 9); }
        if let Some(v) = p.show_annotations { cfg.show_annotations = v; }
        if let Some(v) = p.select_keys { cfg.select_keys = v; }
        if let Some(ref v) = p.custom_select_chars { cfg.custom_select_chars = v.clone(); }
        if let Some(v) = p.punct_style { cfg.punct_style = v; }
        if let Some(v) = p.enable_z_symbols { cfg.enable_z_symbols = v; }
        if let Some(v) = p.romaji_preset { cfg.romaji_preset = v; }
        if let Some(v) = p.dynamic_completion { cfg.enable_dynamic_completion = v; }
        if let Some(v) = p.bilingual_shift { cfg.enable_bilingual_shift = v; }
        if let Some(v) = p.bilingual_case_policy { cfg.bilingual_case_policy = v; }
        if let Some(v) = p.include_fallback_english { cfg.include_fallback_english = v; }
        if let Some(v) = p.enable_dynamic_date { cfg.enable_dynamic_date = v; }
        if let Some(v) = p.enable_dynamic_numeric { cfg.enable_dynamic_numeric = v; }
        if let Some(v) = p.enable_emoji_candidates { cfg.enable_emoji_candidates = v; }
        if let Some(v) = p.enable_history_learning { cfg.enable_history_learning = v; }
        if let Some(v) = p.reset_mode_on_focus_in { cfg.reset_mode_on_focus_in = v; }
        if let Some(v) = p.enable_latin_mode_switch { cfg.enable_latin_mode_switch = v; }
    }

    fn apply_patch_to_session(sess: &mut ImeSession, p: &ConfigPatch) {
        if let Some(st) = p.style {
            sess.set_style(st);
        }
        Self::apply_patch_to_config(&mut sess.config, p);
        sess.sync_romaji_rules();
    }

    fn save_history_if_changed(&mut self, previous_revision: u64) {
        if self.engine.history.persistent_dirty()
            && self.engine.history.persistent_revision() != previous_revision
            && let Err(e) = self.history_store.save(&mut self.engine.history)
        {
            eprintln!("[suzuri-server] Failed to save history: {e}");
        }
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
            Request::Key { sid, event, sensitive } => {
                self.ensure_session(sid);
                if sensitive {
                    self.sensitive_sessions.insert(sid);
                }
                let log = self.debug_log.enabled && !self.sensitive_sessions.contains(&sid);
                let previous_revision = self.engine.history.persistent_revision();
                let sess = self.sessions.get_mut(&sid).unwrap();
                let before = (log && !sess.is_idle()).then(|| sess.debug_snapshot());
                let resp = sess.handle_key(&mut self.engine, Some(&mut self.user_dict), &event);
                self.save_history_if_changed(previous_revision);
                let latency_us = t0.elapsed().as_micros() as u64;
                if log {
                    self.debug_log.input(InputEvent {
                        sid, input: Input::Key(&event), before: before.as_ref(), after: &resp, latency_us,
                    });
                }
                encode_response(&resp, latency_us)
            }
            Request::Select { sid, index } => {
                self.ensure_session(sid);
                let previous_revision = self.engine.history.persistent_revision();
                let sess = self.sessions.get_mut(&sid).unwrap();
                let resp = sess.select_candidate_on_page(&mut self.engine, index);
                self.save_history_if_changed(previous_revision);
                let latency_us = t0.elapsed().as_micros() as u64;
                if self.debug_log.enabled && !self.sensitive_sessions.contains(&sid) {
                    self.debug_log.input(InputEvent {
                        sid, input: Input::Select(index), before: None, after: &resp, latency_us,
                    });
                }
                encode_response(&resp, latency_us)
            }
            Request::FocusIn { sid, surrounding, sensitive } => {
                if sensitive {
                    self.sensitive_sessions.insert(sid);
                } else {
                    self.sensitive_sessions.remove(&sid);
                }
                self.engine.history.reset_document();
                let sess = self.session_mut(sid);
                sess.focus_in(surrounding.as_deref());
                let reply = format!("{{\"ok\":true,\"mode_label\":\"{}\"}}", sess.mode_label());
                self.log_marker(sid, "focus_in");
                reply
            }
            Request::FocusOut { sid } => {
                if let Some(sess) = self.sessions.get_mut(&sid) {
                    sess.focus_out();
                }
                self.log_marker(sid, "focus_out");
                self.sensitive_sessions.remove(&sid);
                "{\"ok\":true}".to_string()
            }
            Request::Reset { sid } => {
                if let Some(sess) = self.sessions.get_mut(&sid) {
                    sess.reset();
                }
                self.log_marker(sid, "reset");
                "{\"ok\":true}".to_string()
            }
            Request::Close { sid } => {
                self.sessions.remove(&sid);
                self.log_marker(sid, "close");
                self.sensitive_sessions.remove(&sid);
                "{\"ok\":true}".to_string()
            }
            Request::Config { sid, patch } => {
                if let Some(enabled) = patch.enable_debug_log {
                    self.debug_log.enabled = self.debug_log_forced || enabled;
                }
                Self::apply_patch_to_config(&mut self.default_config, &patch);
                if let Some(w) = patch.mru_weight {
                    self.engine.config.w_mru = w.clamp(0.0, 2.0);
                }
                if let Some(w) = patch.correction_weight {
                    self.engine.config.w_correction = w.clamp(0.0, 6.0);
                }
                if let Some(target_sid) = sid {
                    let sess = self.session_mut(target_sid);
                    Self::apply_patch_to_session(sess, &patch);
                    format!("{{\"ok\":true,\"mode_label\":\"{}\"}}", sess.mode_label())
                } else {
                    for sess in self.sessions.values_mut() {
                        Self::apply_patch_to_session(sess, &patch);
                    }
                    "{\"ok\":true}".to_string()
                }
            }
            Request::SetMode { sid, mode } => {
                let sess = self.session_mut(sid);
                sess.set_mode(mode);
                let reply = format!("{{\"ok\":true,\"mode_label\":\"{}\"}}", sess.mode_label());
                self.log_marker(sid, "set_mode");
                reply
            }
            Request::ToggleLatin { sid } => {
                let sess = self.session_mut(sid);
                sess.toggle_latin_mode();
                let reply = format!("{{\"ok\":true,\"mode_label\":\"{}\"}}", sess.mode_label());
                self.log_marker(sid, "toggle_latin");
                reply
            }
            Request::SetStyle { sid, style } => {
                self.default_config.style = style;
                let sess = self.session_mut(sid);
                sess.set_style(style);
                let reply = format!("{{\"ok\":true,\"mode_label\":\"{}\"}}", sess.mode_label());
                self.log_marker(sid, "set_style");
                reply
            }
            Request::ClearHistory => match self.history_store.clear(&mut self.engine.history) {
                Ok(()) => "{\"ok\":true}".to_string(),
                Err(e) => encode_error(&format!("failed to clear history: {e}")),
            },
            Request::ClearDebugLog => match self.debug_log.clear() {
                Ok(()) => "{\"ok\":true}".to_string(),
                Err(e) => encode_error(&format!("failed to clear debug log: {e}")),
            },
            Request::ReloadDict => {
                let path = self.user_dict.path().to_path_buf();
                self.user_dict = UserDictStore::load(path, &mut self.engine.dict);
                let mut tmp_rules = suzuri_ime_core::RomajiRules::default();
                let n_romaji = tmp_rules.load_custom_tsv(&self.custom_romaji_path);
                self.custom_romaji_rules = tmp_rules.custom;
                let mut new_km = KeyMap::default();
                let n_keys = new_km.load_tsv(&self.keymap_path);
                self.keymap = new_km;
                for sess in self.sessions.values_mut() {
                    sess.romaji_rules.custom = self.custom_romaji_rules.clone();
                    sess.keymap = self.keymap.clone();
                }
                eprintln!(
                    "[suzuri-server] Reloaded user dict, custom romaji ({n_romaji}), keymap ({n_keys})"
                );
                format!("{{\"ok\":true,\"custom_romaji\":{n_romaji},\"keymap_rules\":{n_keys}}}")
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
    PathBuf::from(format!("/tmp/suzuri-ime-{}/suzuri-ime.sock", current_uid()))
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
    for rel in rels {
        for r in roots {
            cands.push(r.join(rel));
        }
    }
    first_existing(&cands)
}

fn handle_client(stream: UnixStream, state: Arc<Mutex<ServerState>>, _guard: ClientSlotGuard) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let Ok(read_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_stream);
    let mut writer = stream;
    let mut line = String::new();

    loop {
        match read_line_limited(&mut reader, &mut line, MAX_LINE_BYTES) {
            Ok(Some(0)) => break,
            Ok(None) => {
                let mut err = encode_error("request line exceeds maximum allowed size");
                err.push('\n');
                let _ = writer.write_all(err.as_bytes());
                let _ = writer.flush();
                break;
            }
            Ok(Some(_)) => {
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
                let mut reply = reply;
                reply.push('\n');
                if writer.write_all(reply.as_bytes()).is_err() || writer.flush().is_err() {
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
    let mut english_override: Option<PathBuf> = None;
    let mut ja_en_override: Option<PathBuf> = None;
    let mut emoji_override: Option<PathBuf> = None;
    let mut user_dict_path = default_user_dict_path();
    let mut history_path = default_history_path();
    let mut custom_romaji_path = default_custom_romaji_path();
    let mut keymap_path = default_keymap_path();
    let mut default_style = InputStyle::SkkHybrid;
    let mut debug_log_path = debug_log::default_path();
    let mut debug_log_forced = env::var("SUZURI_DEBUG_LOG").as_deref() == Ok("1");

    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == "review-log" || arg == "log-review") {
        args.next();
        if let Err(e) = review_log::run(args, &mut io::stdout().lock()) {
            eprintln!("suzuri-server review-log: {e}");
            std::process::exit(1);
        }
        return;
    }
    let mut args = args.map(|arg| arg.into_string().expect("expected valid UTF-8 argument"));
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--debug-log" => debug_log_forced = true,
            "--debug-log-path" => {
                debug_log_path = Some(PathBuf::from(args.next().expect("--debug-log-path needs path")));
            }
            "--socket" => socket_path = PathBuf::from(args.next().expect("--socket needs path")),
            "--data-dir" => data_dir = Some(PathBuf::from(args.next().expect("--data-dir needs path"))),
            "--dict" => dict_override = Some(PathBuf::from(args.next().expect("--dict needs path"))),
            "--model" => model_override = Some(PathBuf::from(args.next().expect("--model needs path"))),
            "--freq" => freq_override = Some(PathBuf::from(args.next().expect("--freq needs path"))),
            "--colloc" => colloc_override = Some(PathBuf::from(args.next().expect("--colloc needs path"))),
            "--sem" => sem_override = Some(PathBuf::from(args.next().expect("--sem needs path"))),
            "--english" => english_override = Some(PathBuf::from(args.next().expect("--english needs path"))),
            "--ja-en" => ja_en_override = Some(PathBuf::from(args.next().expect("--ja-en needs path"))),
            "--emoji" => emoji_override = Some(PathBuf::from(args.next().expect("--emoji needs path"))),
            "--user-dict" => user_dict_path = PathBuf::from(args.next().expect("--user-dict needs path")),
            "--history" => history_path = PathBuf::from(args.next().expect("--history needs path")),
            "--romaji-tsv" => {
                custom_romaji_path = PathBuf::from(args.next().expect("--romaji-tsv needs path"))
            }
            "--keymap-tsv" => {
                keymap_path = PathBuf::from(args.next().expect("--keymap-tsv needs path"))
            }
            "--style" => {
                let v = args.next().expect("--style needs value");
                default_style = match v.as_str() {
                    "standard" | "std" => InputStyle::Standard,
                    _ => InputStyle::SkkHybrid,
                };
            }
            "--help" | "-h" => {
                eprintln!(
                    "suzuri-server [--socket PATH] [--data-dir DIR] [--dict PATH] [--model PATH] [--freq PATH] [--colloc PATH] [--sem PATH] [--english PATH] [--ja-en PATH] [--user-dict PATH] [--history PATH] [--romaji-tsv PATH] [--keymap-tsv PATH] [--style skk_hybrid|standard] [--debug-log] [--debug-log-path PATH]\nsuzuri-server review-log [PATH...] [--last N] [--json]"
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
                    "dicts/merged_v9_games.szdk",
                    "merged_v9_games.szdk",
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
                "colloc_v5.szcl",
                "artifacts/colloc_v5.szcl",
                "colloc_v4.szcl",
                "artifacts/colloc_v4.szcl",
                "colloc_v3.szcl",
                "artifacts/colloc_v3.szcl",
                "colloc_v2.szcl",
                "artifacts/colloc_v2.szcl",
            ],
        )
    });
    let sem_path = sem_override.or_else(|| {
        resolve_artifact(&roots, &["sem_ruri_v1.szsm", "artifacts/sem_ruri_v1.szsm"])
    });
    let english_path = english_override.or_else(|| {
        resolve_artifact(
            &roots,
            &[
                "english_v1.tsv",
                "dicts/english_v1.tsv",
                "artifacts/english_v1.tsv",
            ],
        )
    });
    let ja_en_path = ja_en_override.or_else(|| {
        resolve_artifact(
            &roots,
            &[
                "ja_en_v1.tsv",
                "dicts/ja_en_v1.tsv",
                "artifacts/ja_en_v1.tsv",
            ],
        )
    });
    let emoji_path = emoji_override.or_else(|| {
        resolve_artifact(
            &roots,
            &[
                "emoji_v1.tsv",
                "dicts/emoji_v1.tsv",
                "artifacts/emoji_v1.tsv",
            ],
        )
    });
    let model_path = model_override.or_else(|| {
        resolve_artifact(
            &roots,
            &[
                "skk_reranker_v11.szsk",
                "artifacts/skk_reranker_v11.szsk",
                "skk_reranker_v10.szsk",
                "artifacts/skk_reranker_v10.szsk",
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
    if let Some(ref p) = english_path {
        match suzuri_skk::EnglishLexicon::load_tsv(p) {
            Ok(lex) => {
                eprintln!("[suzuri-server] Loaded english {:?} ({} words)", p, lex.len());
                dict.english = lex;
            }
            Err(e) => {
                eprintln!("[suzuri-server] Warning: failed to load english {:?}: {e}", p);
            }
        }
    }
    if let Some(ref p) = ja_en_path {
        match suzuri_skk::JaEnLexicon::load_tsv(p) {
            Ok(lex) => {
                eprintln!("[suzuri-server] Loaded ja_en {:?} ({} readings)", p, lex.len());
                dict.ja_en = lex;
            }
            Err(e) => {
                eprintln!("[suzuri-server] Warning: failed to load ja_en {:?}: {e}", p);
            }
        }
    }
    if let Some(ref p) = emoji_path {
        match suzuri_skk::EmojiLexicon::load_tsv(p) {
            Ok(lex) => {
                eprintln!("[suzuri-server] Loaded emoji {:?} ({} keys)", p, lex.len());
                dict.emoji = lex;
            }
            Err(e) => {
                eprintln!("[suzuri-server] Warning: failed to load emoji {:?}: {e}", p);
            }
        }
    }

    let user_dict = UserDictStore::load(user_dict_path, &mut dict);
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
    let mut engine = SuzuriSkkEngine::new(dict, model, engine_cfg);
    let history_store = HistoryStore::load(history_path, &mut engine.history);
    eprintln!("[suzuri-server] History store: {:?}", history_store.path());

    let mut tmp_rules = suzuri_ime_core::RomajiRules::default();
    let n_custom = tmp_rules.load_custom_tsv(&custom_romaji_path);
    if n_custom > 0 {
        eprintln!(
            "[suzuri-server] Loaded {} custom romaji rules from {:?}",
            n_custom, custom_romaji_path
        );
    }

    let mut keymap = KeyMap::default();
    let n_km = keymap.load_tsv(&keymap_path);
    if n_km > 0 {
        eprintln!(
            "[suzuri-server] Loaded {} keymap overrides from {:?}",
            n_km, keymap_path
        );
    }

    eprintln!(
        "[suzuri-server] Engine ready in {:.1} ms",
        t0.elapsed().as_secs_f64() * 1000.0
    );

    let my_uid = current_uid();
    if let Some(parent) = socket_path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Ok(meta) = fs::symlink_metadata(parent) {
                if meta.file_type().is_symlink() {
                    panic!("refusing to bind socket inside symlink directory {:?}", parent);
                }
                if parent
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("suzuri-ime-"))
                {
                    if meta.uid() != my_uid {
                        panic!(
                            "refusing to use socket directory {:?} owned by uid {} (expected {})",
                            parent,
                            meta.uid(),
                            my_uid
                        );
                    }
                    let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
                }
            } else {
                fs::create_dir_all(parent)
                    .unwrap_or_else(|e| panic!("failed to create socket dir {:?}: {e}", parent));
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
    }
    if let Ok(meta) = fs::symlink_metadata(&socket_path) {
        if meta.file_type().is_socket() {
            let _ = fs::remove_file(&socket_path);
        } else {
            panic!(
                "refusing to overwrite non-socket file at {:?}",
                socket_path
            );
        }
    }

    // Bind with umask 0077 so the socket is created as 0600 atomically (no bind->chmod TOCTOU).
    let prev_umask = unsafe { umask(0o077) };
    let bind_res = UnixListener::bind(&socket_path);
    unsafe { umask(prev_umask) };
    let listener =
        bind_res.unwrap_or_else(|e| panic!("failed to bind Unix socket {:?}: {e}", socket_path));
    let _ = fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600));
    eprintln!("[suzuri-server] Listening on {:?} (uid={})", socket_path, my_uid);

    let state = Arc::new(Mutex::new(ServerState {
        engine,
        user_dict,
        history_store,
        custom_romaji_path,
        custom_romaji_rules: tmp_rules.custom,
        keymap_path,
        keymap,
        default_config: ImeConfig {
            style: default_style,
            ..Default::default()
        },
        sessions: HashMap::new(),
        sensitive_sessions: HashSet::new(),
        debug_log: DebugLog::new(debug_log_path, debug_log_forced),
        debug_log_forced,
    }));

    let active_clients = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                if !verify_peer_uid(&s, my_uid) {
                    eprintln!("[suzuri-server] Rejected connection from mismatched UID");
                    continue;
                }
                let prev = active_clients.fetch_add(1, Ordering::AcqRel);
                if prev >= MAX_ACTIVE_CLIENTS {
                    active_clients.fetch_sub(1, Ordering::AcqRel);
                    eprintln!("[suzuri-server] Rejected connection: client limit reached");
                    continue;
                }
                let guard = ClientSlotGuard {
                    counter: Arc::clone(&active_clients),
                };
                let st = Arc::clone(&state);
                thread::spawn(move || handle_client(s, st, guard));
            }
            Err(e) => {
                eprintln!("[suzuri-server] accept error: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn debug_test_state(dir: &Path, enabled: bool, debug_log_forced: bool) -> ServerState {
        let dict = SkkDict::from_str_skk(";; okuri-nasi entries.\nしゃしん /写真/写心/\n");
        let mut engine = SuzuriSkkEngine::new(dict, None, EngineConfig::default());
        ServerState {
            history_store: HistoryStore::load(dir.join("history.tsv"), &mut engine.history),
            user_dict: UserDictStore::load(dir.join("user.skk"), &mut engine.dict),
            engine,
            custom_romaji_path: dir.join("romaji.tsv"),
            custom_romaji_rules: Vec::new(),
            keymap_path: dir.join("keymap.tsv"),
            keymap: KeyMap::default(),
            default_config: ImeConfig::default(),
            sessions: HashMap::new(),
            sensitive_sessions: HashSet::new(),
            debug_log: DebugLog::new(Some(dir.join("input.jsonl")), enabled),
            debug_log_forced,
        }
    }

    #[test]
    fn startup_debug_log_opt_in_overrides_config_false() {
        let dir = debug_log::TestDir::new();
        let mut state = debug_test_state(&dir.0, true, true);
        state.handle_request(parse_request(r#"{"op":"config","enable_debug_log":false}"#).unwrap());
        state.handle_request(parse_request(r#"{"op":"focus_in","sid":5}"#).unwrap());
        assert!(dir.0.join("input.jsonl").exists());
    }

    #[test]
    fn debug_log_excludes_sensitive_sessions_and_keys_and_clears_via_rpc() {
        let dir = debug_log::TestDir::new();
        let path = dir.0.join("input.jsonl");
        let mut state = debug_test_state(&dir.0, false, false);
        let mut send = |line: &str| state.handle_request(parse_request(line).unwrap());
        send(r#"{"op":"focus_in","sid":5}"#);
        send(r#"{"op":"key","sid":5,"sym":97,"unicode":"a"}"#);
        assert!(!path.exists());
        send(r#"{"op":"config","enable_debug_log":true}"#);
        for line in [
            r#"{"op":"focus_in","sid":7,"sensitive":true,"surrounding":"private"}"#,
            r#"{"op":"key","sid":7,"sym":97,"unicode":"a","surrounding":"private"}"#,
            r#"{"op":"select","sid":7,"index":0}"#,
            r#"{"op":"reset","sid":7}"#,
            r#"{"op":"focus_out","sid":7}"#,
            r#"{"op":"focus_in","sid":8,"sensitive":true}"#,
            r#"{"op":"close","sid":8}"#,
            r#"{"op":"key","sid":9,"sym":97,"unicode":"a","sensitive":true}"#,
            r#"{"op":"select","sid":9,"index":0}"#,
        ] {
            send(line);
        }
        assert!(!path.exists());
        send(r#"{"op":"focus_in","sid":7,"sensitive":false}"#);
        send(r#"{"op":"focus_in","sid":8,"sensitive":false}"#);
        send(r#"{"op":"key","sid":7,"sym":97,"unicode":"a","surrounding":"outside一二三四五六七八九十天地玄黄宇宙"}"#);
        let logged = fs::read_to_string(&path).unwrap();
        assert_eq!(logged.lines().count(), 3);
        assert!(logged.contains(r#""surrounding_tail":"一二三四五六七八九十天地玄黄宇宙""#));
        assert!(!logged.contains("outside"));
        send(r#"{"op":"config","enable_debug_log":false}"#);
        send(r#"{"op":"reset","sid":7}"#);
        assert_eq!(fs::read_to_string(&path).unwrap(), logged);
        assert_eq!(send(r#"{"op":"clear_debug_log"}"#), r#"{"ok":true}"#);
        assert!(!path.exists());
    }

    #[test]
    fn debug_log_does_not_count_retro_conversion_as_undo() {
        let dir = debug_log::TestDir::new();
        let path = dir.0.join("input.jsonl");
        let mut state = debug_test_state(&dir.0, true, false);
        let request = r#"{"op":"key","sid":1,"sym":32,"ctrl":true,"shift":true,"surrounding":"今日はしゃしん"}"#;
        let reply = state.handle_request(parse_request(request).unwrap());
        assert!(reply.contains(r#""delete_surrounding_chars":4"#), "{reply}");
        assert!(fs::read_to_string(&path).unwrap().contains(r#""undo_commit":false"#));
        let mut out = Vec::new();
        review_log::run([path.into_os_string(), "--json".into()].into_iter(), &mut out).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains(r#""undos":0"#), "{out}");
    }

    #[test]
    fn debug_log_counts_custom_cancel_and_backspace_during_conversion() {
        let dir = debug_log::TestDir::new();
        let path = dir.0.join("input.jsonl");
        let mut state = debug_test_state(&dir.0, true, false);
        state.keymap.set_str(suzuri_ime_core::Action::Cancel, "Ctrl+k");
        let mut send = |line: &str| state.handle_request(parse_request(line).unwrap());
        send(r#"{"op":"key","sid":1,"sym":65288}"#);
        for ch in "Syasin ".chars() {
            send(&format!(
                r#"{{"op":"key","sid":1,"sym":{},"unicode":"{ch}","shift":{}}}"#,
                ch as u32,
                ch.is_ascii_uppercase(),
            ));
        }
        send(r#"{"op":"key","sid":1,"sym":65288}"#);
        send(r#"{"op":"key","sid":1,"sym":107,"ctrl":true}"#);
        let logged = fs::read_to_string(&path).unwrap();
        assert_eq!(logged.matches(r#""cancelled":true"#).count(), 2);
        assert!(logged.contains(r#""preedit_before":"▼写真","aux_up_before":"#));
        let mut out = Vec::new();
        review_log::run([path.into_os_string(), "--json".into()].into_iter(), &mut out).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains(r#""cancellations":2"#), "{out}");
        assert!(out.contains(r#""cancelled_preedits":[{"sid":1,"preedit":"▼写真"},{"sid":1,"preedit":"▽しゃしん"}]"#), "{out}");
    }

    #[test]
    fn debug_log_records_actual_conversion_outcomes() {
        let dir = debug_log::TestDir::new();
        let path = dir.0.join("input.jsonl");
        let mut state = debug_test_state(&dir.0, true, false);
        let mut send = |line: &str| state.handle_request(parse_request(line).unwrap());
        send(r#"{"op":"config","bilingual_shift":false,"select_keys":"digits"}"#);
        for ch in "Syasin ".chars() {
            send(&format!(
                r#"{{"op":"key","sid":1,"sym":{},"unicode":"{ch}","shift":{}}}"#,
                ch as u32,
                ch.is_ascii_uppercase(),
            ));
        }
        send(r#"{"op":"key","sid":1,"sym":50,"unicode":"2"}"#);
        send(r#"{"op":"key","sid":1,"sym":65288,"ctrl":true}"#);
        send(r#"{"op":"key","sid":1,"sym":32,"unicode":" "}"#);
        send(r#"{"op":"select","sid":1,"index":0}"#);
        send(r#"{"op":"key","sid":1,"sym":89,"unicode":"Y","shift":true}"#);
        send(r#"{"op":"key","sid":1,"sym":111,"unicode":"o"}"#);
        send(r#"{"op":"key","sid":1,"sym":101,"unicode":"e","ctrl":true}"#);
        send(r#"{"op":"key","sid":1,"sym":65307}"#);
        let mut out = Vec::new();
        review_log::run([path.into_os_string(), "--json".into()].into_iter(), &mut out).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains(r#""candidate_selections":2,"non_top_1":1,"undos":1,"cancellations":1,"zero_candidate_conversions":1"#), "{out}");
        assert!(out.contains(r#""before":"写心","replacement":"写真""#), "{out}");
    }

    #[test]
    fn clear_history_is_not_undone_by_the_next_commit() {
        let dir = env::temp_dir().join(format!("suzuri-clear-history-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let history_path = dir.join("history.tsv");
        fs::write(&history_path, "M\tふるい\t古い\n").unwrap();

        let dict = SkkDict::from_str_skk(";; okuri-nasi entries.\nしゃしん /写真/\n");
        let mut engine = SuzuriSkkEngine::new(dict, None, EngineConfig::default());
        let history_store = HistoryStore::load(history_path.clone(), &mut engine.history);
        let mut state = ServerState {
            engine,
            user_dict: UserDictStore::load(dir.join("user.skk"), &mut SkkDict::from_str_skk("")),
            history_store,
            custom_romaji_path: dir.join("romaji.tsv"),
            custom_romaji_rules: Vec::new(),
            keymap_path: dir.join("keymap.tsv"),
            keymap: KeyMap::default(),
            default_config: ImeConfig::default(),
            sessions: HashMap::new(),
            sensitive_sessions: HashSet::new(),
            debug_log: DebugLog::new(None, false),
            debug_log_forced: false,
        };
        let mut send = |line: &str| state.handle_request(parse_request(line).unwrap());

        assert!(send(r#"{"op":"clear_history"}"#).contains("\"ok\":true"));
        assert!(!history_path.exists());

        for ch in "Syasin \n".chars() {
            let sym = if ch == '\n' { 0xff0d } else { ch as u32 };
            let unicode = if ch == '\n' {
                String::new()
            } else {
                ch.to_string()
            };
            send(&format!(
                r#"{{"op":"key","sid":1,"sym":{sym},"unicode":"{unicode}"}}"#
            ));
        }
        let saved = fs::read_to_string(&history_path).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert!(saved.contains("写真"), "{saved}");
        assert!(!saved.contains("古い"), "{saved}");
    }
}
