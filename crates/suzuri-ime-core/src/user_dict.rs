//! Persistent UTF-8 SKK user dictionary (`~/.local/share/suzuri-ime/user_dict.utf8.skk`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use suzuri_skk::{SessionHistory, SkkDict};

/// Resolve default data directory (`$XDG_DATA_HOME/suzuri-ime` or `~/.local/share/suzuri-ime`).
pub fn default_user_data_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("suzuri-ime");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".local/share/suzuri-ime");
        }
    }
    PathBuf::from(".")
}

/// Resolve default user dictionary path (`~/.local/share/suzuri-ime/user_dict.utf8.skk`).
pub fn default_user_dict_path() -> PathBuf {
    default_user_data_dir().join("user_dict.utf8.skk")
}

/// Resolve default history persistence path (`~/.local/share/suzuri-ime/history.tsv`).
pub fn default_history_path() -> PathBuf {
    default_user_data_dir().join("history.tsv")
}

/// Persistent storage for `SessionHistory` (MRU + contextual correction memory).
#[derive(Debug, Clone)]
pub struct HistoryStore {
    path: PathBuf,
}

impl HistoryStore {
    pub fn load(path: PathBuf, history: &mut SessionHistory) -> Self {
        if let Ok(text) = fs::read_to_string(&path) {
            history.load_tsv_str(&text);
        }
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn save(&self, history: &mut SessionHistory) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let tmp = self.path.with_extension("tsv.tmp");
        let serialized = history.serialize_tsv();
        fs::write(&tmp, serialized)?;
        fs::rename(&tmp, &self.path)?;
        history.mark_persisted();
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct UserDictStore {
    path: PathBuf,
    entries: Vec<(String, String, Option<String>)>,
}

impl UserDictStore {
    pub fn load(path: PathBuf, dict: &mut SkkDict) -> Self {
        let mut entries = Vec::new();
        if let Ok(text) = fs::read_to_string(&path) {
            for line in text.lines() {
                let s = line.trim();
                if s.is_empty() || s.starts_with(";;") {
                    continue;
                }
                let Some(sp) = s.find(' ') else {
                    continue;
                };
                let key = s[..sp].trim();
                let body = s[sp + 1..].trim();
                if key.is_empty() || !body.starts_with('/') {
                    continue;
                }
                for raw in body.trim_matches('/').split('/') {
                    if raw.is_empty() {
                        continue;
                    }
                    let (surf, ann) = match raw.split_once(';') {
                        Some((a, b)) => (a.trim(), Some(b.trim().to_string())),
                        None => (raw.trim(), None),
                    };
                    if !surf.is_empty() {
                        dict.add_user_word(key, surf, ann.as_deref());
                        entries.push((key.to_string(), surf.to_string(), ann));
                    }
                }
            }
        }
        Self { path, entries }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn add_and_save(
        &mut self,
        dict: &mut SkkDict,
        reading: &str,
        surface: &str,
        annotation: Option<&str>,
    ) -> io::Result<()> {
        let ann = annotation.map(|s| s.to_string());
        dict.add_user_word(reading, surface, annotation);
        self.entries
            .retain(|(r, s, _)| !(r == reading && s == surface));
        self.entries
            .insert(0, (reading.to_string(), surface.to_string(), ann));
        self.save()
    }

    pub fn remove_and_save(
        &mut self,
        dict: &mut SkkDict,
        reading: &str,
        surface: &str,
    ) -> io::Result<bool> {
        let removed_dict = dict.remove_user_word(reading, surface);
        let before = self.entries.len();
        self.entries
            .retain(|(r, s, _)| !(r == reading && s == surface));
        let removed_list = self.entries.len() < before;
        if removed_dict || removed_list {
            self.save()?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn save(&self) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let mut out = String::from(
            ";; suzuri-ime user dictionary (UTF-8 SKK)\n;; okuri-nasi entries.\n",
        );
        // Group by reading preserving recency order
        let mut grouped: Vec<(&str, Vec<(&str, Option<&str>)>)> = Vec::new();
        for (r, s, a) in &self.entries {
            if let Some((_, list)) = grouped.iter_mut().find(|(k, _)| *k == r.as_str()) {
                list.push((s.as_str(), a.as_deref()));
            } else {
                grouped.push((r.as_str(), vec![(s.as_str(), a.as_deref())]));
            }
        }
        for (r, list) in grouped {
            out.push_str(r);
            out.push_str(" /");
            for (s, a) in list {
                out.push_str(s);
                if let Some(ann) = a {
                    out.push(';');
                    out.push_str(ann);
                }
                out.push('/');
            }
            out.push('\n');
        }
        let tmp = self.path.with_extension("skk.tmp");
        fs::write(&tmp, out)?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}
