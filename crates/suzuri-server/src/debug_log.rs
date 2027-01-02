use std::env;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use suzuri_ime_core::{ImeResponse, KeyEvent, keysym};

use crate::protocol::push_escaped;

pub const MAX_FILES: usize = 3;
const MAX_BYTES: u64 = 5 * 1024 * 1024;
const O_NONBLOCK: i32 = 0o4000;
#[cfg(target_arch = "aarch64")]
const O_NOFOLLOW: i32 = 0o100000;
#[cfg(target_arch = "aarch64")]
const O_DIRECTORY: i32 = 0o40000;
#[cfg(not(target_arch = "aarch64"))]
const O_NOFOLLOW: i32 = 0o400000;
#[cfg(not(target_arch = "aarch64"))]
const O_DIRECTORY: i32 = 0o200000;

pub fn default_path() -> Option<PathBuf> {
    let path = |name| {
        env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    path("SUZURI_DEBUG_LOG_PATH").or_else(|| {
        path("XDG_STATE_HOME")
            .or_else(|| path("HOME").map(|home| home.join(".local/state")))
            .map(|state| state.join("suzuri-ime/debug-input.jsonl"))
    })
}

pub fn rotated(path: &Path, generation: usize) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(format!(".{generation}"));
    name.into()
}

fn invalid_path() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "unsafe debug log path")
}

fn fd_path(file: &File) -> PathBuf {
    use std::os::fd::AsRawFd;
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

fn log_parent(path: &Path, create: bool) -> io::Result<File> {
    let path = std::path::absolute(path)?;
    let open_dir = |p: &Path| {
        OpenOptions::new()
            .read(true)
            .custom_flags(O_DIRECTORY | O_NOFOLLOW)
            .open(p)
    };
    let mut dir = open_dir(Path::new("/"))?;
    for part in path.parent().ok_or_else(invalid_path)?.components() {
        match part {
            Component::RootDir | Component::CurDir => continue,
            Component::Normal(name) => {
                let next = fd_path(&dir).join(name);
                dir = match open_dir(&next) {
                    Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                        match DirBuilder::new().mode(0o700).create(&next) {
                            Ok(()) => (),
                            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                            Err(e) => return Err(e),
                        }
                        open_dir(&next)?
                    }
                    result => result?,
                };
            }
            _ => return Err(invalid_path()),
        }
    }
    Ok(dir)
}

fn owned_file(meta: &Metadata) -> bool {
    meta.is_file() && meta.nlink() == 1 && meta.uid() == crate::current_uid()
}

fn check_file(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if owned_file(&meta) => Ok(Some(meta)),
        Ok(_) => Err(invalid_path()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn open_for_review(path: &Path) -> io::Result<File> {
    let parent = log_parent(path, false)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(fd_path(&parent).join(path.file_name().ok_or_else(invalid_path)?))?;
    if !file.metadata()?.is_file() {
        return Err(invalid_path());
    }
    Ok(file)
}

pub struct DebugLog {
    pub enabled: bool,
    path: Option<PathBuf>,
    max_bytes: u64,
    max_files: usize,
    reported_error: bool,
}

impl DebugLog {
    pub fn new(path: Option<PathBuf>, enabled: bool) -> Self {
        Self {
            enabled,
            path,
            max_bytes: MAX_BYTES,
            max_files: MAX_FILES,
            reported_error: false,
        }
    }

    fn directory(&self, create: bool) -> io::Result<(File, PathBuf)> {
        let path = self.path.as_deref().ok_or_else(invalid_path)?;
        let parent = log_parent(path, create)?;
        let meta = parent.metadata()?;
        if meta.uid() != crate::current_uid() || meta.mode() & 0o022 != 0 {
            return Err(invalid_path());
        }
        let local_path = fd_path(&parent).join(path.file_name().ok_or_else(invalid_path)?);
        Ok((parent, local_path))
    }

    pub fn clear(&self) -> io::Result<()> {
        let (_parent, path) = match self.directory(false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        };
        let mut outcome = Ok(());
        for path in
            std::iter::once(path.clone()).chain((1..=self.max_files).map(|i| rotated(&path, i)))
        {
            if let Err(e) = check_file(&path).and_then(|meta| match meta {
                Some(_) => fs::remove_file(path),
                None => Ok(()),
            }) {
                outcome = Err(e);
            }
        }
        outcome
    }

    fn rotate(&self, path: &Path) -> io::Result<()> {
        for i in 1..=self.max_files {
            let path = rotated(path, i);
            if check_file(&path)?.is_some() {
                let file = OpenOptions::new()
                    .read(true)
                    .custom_flags(O_NOFOLLOW | O_NONBLOCK)
                    .open(path)?;
                if !owned_file(&file.metadata()?) {
                    return Err(invalid_path());
                }
                file.set_permissions(Permissions::from_mode(0o600))?;
            }
        }
        for i in (1..self.max_files).rev() {
            let from = rotated(path, i);
            if check_file(&from)?.is_some() {
                fs::rename(from, rotated(path, i + 1))?;
            }
        }
        fs::rename(path, rotated(path, 1))
    }

    fn append(&self, line: &str) -> io::Result<()> {
        let bytes = line.len() as u64;
        if bytes > self.max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "debug event exceeds log size limit",
            ));
        }
        let (_parent, path) = self.directory(true)?;
        let open = || {
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .custom_flags(O_NOFOLLOW | O_NONBLOCK)
                .open(&path)?;
            let meta = file.metadata()?;
            if !owned_file(&meta) {
                return Err(invalid_path());
            }
            if meta.mode() & 0o777 != 0o600 {
                file.set_permissions(Permissions::from_mode(0o600))?;
            }
            Ok((file, meta.len()))
        };
        let (mut file, mut len) = open()?;
        if len.saturating_add(bytes) > self.max_bytes {
            self.rotate(&path)?;
            (file, len) = open()?;
        }
        if let Err(e) = file.write_all(line.as_bytes()) {
            let _ = file.set_len(len);
            return Err(e);
        }
        Ok(())
    }

    fn write(&mut self, mut line: String) {
        line.push_str("}\n");
        match self.append(&line) {
            Ok(()) => self.reported_error = false,
            Err(e) if !self.reported_error => {
                eprintln!("[suzuri-server] Debug log write failed: {e}");
                self.reported_error = true;
            }
            Err(_) => (),
        }
    }

    pub fn marker(&mut self, sid: u64, op: &str) {
        if self.enabled {
            self.write(event_header(sid, op));
        }
    }

    pub fn input(&mut self, event: InputEvent<'_>) {
        let InputEvent {
            sid,
            input,
            before,
            after,
            latency_us,
        } = event;
        let (op, key, index) = match input {
            Input::Key(key) => ("key", Some(key), None),
            Input::Select(index) => ("select", None, Some(index)),
        };
        let mut line = event_header(sid, op);
        let mut unicode = String::new();
        if let Some(ch) = key.and_then(|k| k.unicode) {
            unicode.push(ch);
        }
        let _ = write!(
            line,
            ",\"sym\":{},\"shift\":{},\"ctrl\":{},\"alt\":{},\"super\":{},\"handled\":{},\"latency_us\":{},\"delete_surrounding_chars\":{},\"cand_count\":{},\"cand_cursor\":{},\"zero_candidate_conversion\":{}",
            key.map_or(0, |k| k.sym),
            key.is_some_and(|k| k.shift),
            key.is_some_and(|k| k.ctrl),
            key.is_some_and(|k| k.alt),
            key.is_some_and(|k| k.super_key),
            after.handled,
            latency_us,
            after.delete_surrounding_chars,
            after.total_candidates,
            after
                .committed_candidate
                .or(after.selected_candidate)
                .unwrap_or(after.cand_cursor),
            after.zero_candidate_conversion,
        );
        let _ = write!(line, ",\"undo_commit\":{}", after.undo_commit);
        if let Some(index) = index {
            let _ = write!(
                line,
                ",\"index\":{index},\"selection_valid\":{}",
                after.selected_candidate.is_some()
            );
        }
        if let Some(rank) = after.selected_candidate {
            let _ = write!(line, ",\"selected_rank\":{}", rank + 1);
        }
        if let Some(rank) = after.committed_candidate {
            let _ = write!(line, ",\"committed_rank\":{}", rank + 1);
        }
        string_field(&mut line, "unicode", &unicode);
        string_field(&mut line, "mode_label", &after.mode_label);
        string_field(&mut line, "preedit", &preedit(after));
        string_field(&mut line, "commit", &after.commit);
        string_field(&mut line, "aux_up", &after.aux_up);
        if let Some(previous) = before {
            let previous_preedit = preedit(previous);
            if !previous_preedit.is_empty() || previous.total_candidates != 0 {
                let _ = write!(line, ",\"cand_count_before\":{}", previous.total_candidates);
                string_field(&mut line, "preedit_before", &previous_preedit);
            }
        }
        if let Some(text) = key
            .and_then(|k| k.surrounding_left.as_deref())
            .filter(|s| !s.is_empty())
        {
            let start = text
                .char_indices()
                .rev()
                .nth(15)
                .map_or(0, |(start, _)| start);
            string_field(&mut line, "surrounding_tail", &text[start..]);
        }
        line.push_str(",\"top_candidates\":[");
        for (i, candidate) in after.candidates.iter().take(5).enumerate() {
            if i > 0 {
                line.push(',');
            }
            json_string(&mut line, &candidate.surface);
        }
        line.push(']');
        self.write(line);
    }
}

pub enum Input<'a> {
    Key(&'a KeyEvent),
    Select(usize),
}

pub struct InputEvent<'a> {
    pub sid: u64,
    pub input: Input<'a>,
    pub before: Option<&'a ImeResponse>,
    pub after: &'a ImeResponse,
    pub latency_us: u64,
}

pub fn is_cancel(sym: u32, ctrl: bool) -> bool {
    sym == keysym::ESCAPE || (ctrl && matches!(sym, 0x67 | 0x47))
}

fn preedit(response: &ImeResponse) -> String {
    response
        .preedit
        .iter()
        .map(|span| span.text.as_str())
        .collect()
}

fn event_header(sid: u64, op: &str) -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let mut line = format!("{{\"ts_ms\":{ts},\"sid\":{sid}");
    string_field(&mut line, "op", op);
    line
}

pub fn json_string(out: &mut String, value: &str) {
    out.push('"');
    push_escaped(out, value);
    out.push('"');
}

pub fn string_field(out: &mut String, key: &str, value: &str) {
    let _ = write!(out, ",\"{key}\":");
    json_string(out, value);
}

#[cfg(test)]
pub struct TestDir(pub PathBuf);

#[cfg(test)]
impl TestDir {
    pub fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = env::temp_dir().join(format!(
                "suzuri-debug-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{e}"),
            }
        }
    }
}

#[cfg(test)]
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn rotation_preserves_private_permissions_and_clear_removes_all_generations() {
        let dir = TestDir::new();
        let parent = dir.0.join("private");
        let path = parent.join("input.jsonl");
        let mut log = DebugLog::new(Some(path.clone()), false);
        log.marker(1, "focus_in");
        assert!(!parent.exists());
        log.clear().unwrap();

        log.enabled = true;
        log.max_bytes = 60;
        for sid in 1..=6 {
            log.marker(sid, "focus_in");
        }
        assert_eq!(fs::metadata(&parent).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 4);
        for i in 0..=MAX_FILES {
            let path = if i == 0 {
                path.clone()
            } else {
                rotated(&path, i)
            };
            let meta = fs::metadata(&path).unwrap();
            assert_eq!(meta.mode() & 0o777, 0o600);
            assert!(meta.len() <= log.max_bytes);
            assert!(
                fs::read_to_string(&path)
                    .unwrap()
                    .contains(&format!("\"sid\":{}", 6 - i))
            );
        }
        log.clear().unwrap();
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 0);
    }

    #[test]
    fn refuses_links_and_oversized_records() {
        let dir = TestDir::new();
        let target = dir.0.join("target");
        fs::write(&target, "unchanged").unwrap();
        let path = dir.0.join("input.jsonl");
        symlink(&target, &path).unwrap();
        let mut log = DebugLog::new(Some(path.clone()), true);
        assert!(log.append("event\n").is_err());
        assert!(log.clear().is_err());
        assert!(open_for_review(&path).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "unchanged");
        fs::remove_file(&path).unwrap();
        fs::hard_link(&target, &path).unwrap();
        assert!(log.append("event\n").is_err());
        fs::remove_file(&path).unwrap();
        log.max_bytes = 1;
        assert!(log.append("event\n").is_err());
        assert!(!path.exists());
        let alias = dir.0.join("alias");
        symlink(&dir.0, &alias).unwrap();
        let log = DebugLog::new(Some(alias.join("input.jsonl")), true);
        assert!(log.append("event\n").is_err());
        assert!(!path.exists());
    }
}
