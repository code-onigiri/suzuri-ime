//! フラットアリーナ SKK 辞書および厳密 SKK / 送り省略統一候補生成器。
//!
//! - `okuri-ari` / `okuri-nasi` を分離保持し、二分探索で O(log N) 検索。
//! - 厳密 SKK（送り明示）・送り省略（自動送り分割＋形容動詞語尾＋語幹単漢字救済＋誤活用ガード）を統一処理。
//! - 追加辞書オーバーレイ（`load_extra_skk`）およびコーパス頻度事前ソート（`FreqTable`）により枠落ちを防止。

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;

const SZDK_MAGIC: &[u8; 8] = b"SZDK0001";

use crate::colloc::CollocTable;
use crate::emoji::EmojiLexicon;
use crate::english::EnglishLexicon;
use crate::ja_en::JaEnLexicon;
use crate::freq::FreqTable;
use crate::sem::SemTable;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateKind {
    Word,
    OkuriAri,
    SingleKanji,
    ProperNoun,
    KanaFallback,
    /// Meltype bilingual English/tech candidate when romaji cannot cleanly form kana.
    EnglishBroken,
    /// Meltype bilingual English/tech candidate when Japanese reading also exists.
    EnglishAmbig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateSource {
    UserDict,
    SystemDict,
    DomainDict,
    EnglishDict,
    Fallback,
}

#[derive(Debug, Clone)]
pub struct Candidate {
    /// 表示・確定する最終表記（例: `送り`, `履い`, `構成`）
    pub surface: String,
    /// 語幹表記（送りあり時は漢字部分、送りなし時は `surface` と同一）
    pub stem: String,
    /// 送り仮名末尾（例: `Some("り")`, `Some("いた")`, 送りなし時は `None`）
    pub okuri: Option<String>,
    /// 変換に使った読み（入力読みまたは語幹読み）
    pub reading: String,
    /// 辞書注釈（あれば）
    pub annotation: Option<String>,
    /// 辞書内順位に基づく事前スコア (0, 1]
    pub dict_prior: f32,
    /// コーパス Unigram 頻度事前スコア `[0, 1]`（`FreqTable` 未設定時は 0.0）
    pub freq_prior: f32,
    /// ユーザーが送りを明示指定した候補か
    pub is_explicit_okuri: bool,
    pub source: CandidateSource,
    pub kind: CandidateKind,
}

#[derive(Debug, Clone, Copy)]
struct CompactEntry {
    surf_off: u32,
    surf_len: u16,
    /// 条件付き送り（`[く/往/]` の `く`）を `surf_off + surf_len` の直後に格納
    cond_len: u16,
    ann_off: u32,
    ann_len: u16,
    rank: u16,
}

#[derive(Debug, Clone, Copy)]
struct KeySpan {
    key_off: u32,
    key_len: u16,
    entry_count: u16,
    entry_start: u32,
}

#[derive(Debug, Clone)]
struct OverlayEntry {
    surface: String,
    annotation: Option<String>,
    is_user: bool,
}

/// フラットアリーナ表現の SKK 辞書＋拡張/ユーザー辞書オーバーレイ＋頻度テーブル。
#[derive(Debug, Clone, Default)]
pub struct SkkDict {
    text_blob: Vec<u8>,
    ari_keys: Vec<KeySpan>,
    ari_entries: Vec<CompactEntry>,
    nasi_keys: Vec<KeySpan>,
    nasi_entries: Vec<CompactEntry>,
    overlay_ari: HashMap<String, Vec<OverlayEntry>>,
    overlay_nasi: HashMap<String, Vec<OverlayEntry>>,
    pub freq: FreqTable,
    pub colloc: CollocTable,
    pub sem: SemTable,
    pub english: EnglishLexicon,
    pub ja_en: JaEnLexicon,
    pub emoji: EmojiLexicon,
    pub total_entries: usize,
    pub extra_entries: usize,
    pub label: String,
}

impl SkkDict {
    pub fn empty() -> Self {
        Self {
            label: "empty".to_string(),
            ..Default::default()
        }
    }

    /// 拡張子または先頭マジックに応じて `SZDK0001` バイナリ辞書または UTF-8 SKK 辞書を自動ロードする。
    pub fn load_auto(path: &Path) -> io::Result<Self> {
        let mut f = File::open(path)?;
        let mut head = [0u8; 8];
        if f.read_exact(&mut head).is_ok() && &head == SZDK_MAGIC {
            return Self::load_szdk(path);
        }
        Self::load_utf8(path)
    }

    /// コンパイル済みフラットアリーナ辞書 (`SZDK0001`) を保存する（起動 20x 高速化用）。
    pub fn save_szdk(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut w = BufWriter::new(File::create(path)?);
        w.write_all(SZDK_MAGIC)?;
        w.write_all(&(self.text_blob.len() as u64).to_le_bytes())?;
        w.write_all(&(self.ari_keys.len() as u32).to_le_bytes())?;
        w.write_all(&(self.ari_entries.len() as u32).to_le_bytes())?;
        w.write_all(&(self.nasi_keys.len() as u32).to_le_bytes())?;
        w.write_all(&(self.nasi_entries.len() as u32).to_le_bytes())?;
        w.write_all(&self.text_blob)?;
        let write_keys = |w: &mut BufWriter<File>, ks: &[KeySpan]| -> io::Result<()> {
            for k in ks {
                w.write_all(&k.key_off.to_le_bytes())?;
                w.write_all(&k.key_len.to_le_bytes())?;
                w.write_all(&k.entry_count.to_le_bytes())?;
                w.write_all(&k.entry_start.to_le_bytes())?;
            }
            Ok(())
        };
        let write_entries = |w: &mut BufWriter<File>, es: &[CompactEntry]| -> io::Result<()> {
            for e in es {
                w.write_all(&e.surf_off.to_le_bytes())?;
                w.write_all(&e.surf_len.to_le_bytes())?;
                w.write_all(&e.cond_len.to_le_bytes())?;
                w.write_all(&e.ann_off.to_le_bytes())?;
                w.write_all(&e.ann_len.to_le_bytes())?;
                w.write_all(&e.rank.to_le_bytes())?;
            }
            Ok(())
        };
        write_keys(&mut w, &self.ari_keys)?;
        write_entries(&mut w, &self.ari_entries)?;
        write_keys(&mut w, &self.nasi_keys)?;
        write_entries(&mut w, &self.nasi_entries)?;
        w.flush()
    }

    /// コンパイル済みフラットアリーナ辞書 (`SZDK0001`) を一括ロードする（テキスト解析・ソートゼロ）。
    pub fn load_szdk(path: &Path) -> io::Result<Self> {
        let mut r = BufReader::new(File::open(path)?);
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)?;
        if &magic != SZDK_MAGIC {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid SZDK0001 magic"));
        }
        let mut b8 = [0u8; 8];
        let mut b4 = [0u8; 4];
        r.read_exact(&mut b8)?;
        let blob_len_u64 = u64::from_le_bytes(b8);
        r.read_exact(&mut b4)?;
        let n_ak = u32::from_le_bytes(b4) as usize;
        r.read_exact(&mut b4)?;
        let n_ae = u32::from_le_bytes(b4) as usize;
        r.read_exact(&mut b4)?;
        let n_nk = u32::from_le_bytes(b4) as usize;
        r.read_exact(&mut b4)?;
        let n_ne = u32::from_le_bytes(b4) as usize;

        const MAX_SZDK_BLOB: u64 = 512 * 1024 * 1024;
        const MAX_SZDK_KEYS: usize = 10_000_000;
        const MAX_SZDK_ENTRIES: usize = 20_000_000;
        if blob_len_u64 > MAX_SZDK_BLOB
            || n_ak > MAX_SZDK_KEYS
            || n_nk > MAX_SZDK_KEYS
            || n_ae > MAX_SZDK_ENTRIES
            || n_ne > MAX_SZDK_ENTRIES
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "SZDK0001 header counts exceed safety bounds",
            ));
        }
        let blob_len = blob_len_u64 as usize;

        let mut text_blob = vec![0u8; blob_len];
        r.read_exact(&mut text_blob)?;

        let read_keys = |r: &mut BufReader<File>, n: usize| -> io::Result<Vec<KeySpan>> {
            let mut raw = vec![0u8; n * 12];
            r.read_exact(&mut raw)?;
            let mut out = Vec::with_capacity(n);
            for c in raw.chunks_exact(12) {
                out.push(KeySpan {
                    key_off: u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                    key_len: u16::from_le_bytes([c[4], c[5]]),
                    entry_count: u16::from_le_bytes([c[6], c[7]]),
                    entry_start: u32::from_le_bytes([c[8], c[9], c[10], c[11]]),
                });
            }
            Ok(out)
        };
        let read_entries = |r: &mut BufReader<File>, n: usize| -> io::Result<Vec<CompactEntry>> {
            let mut raw = vec![0u8; n * 16];
            r.read_exact(&mut raw)?;
            let mut out = Vec::with_capacity(n);
            for c in raw.chunks_exact(16) {
                out.push(CompactEntry {
                    surf_off: u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                    surf_len: u16::from_le_bytes([c[4], c[5]]),
                    cond_len: u16::from_le_bytes([c[6], c[7]]),
                    ann_off: u32::from_le_bytes([c[8], c[9], c[10], c[11]]),
                    ann_len: u16::from_le_bytes([c[12], c[13]]),
                    rank: u16::from_le_bytes([c[14], c[15]]),
                });
            }
            Ok(out)
        };

        let ari_keys = read_keys(&mut r, n_ak)?;
        let ari_entries = read_entries(&mut r, n_ae)?;
        let nasi_keys = read_keys(&mut r, n_nk)?;
        let nasi_entries = read_entries(&mut r, n_ne)?;
        let total_entries = ari_entries.len() + nasi_entries.len();

        Ok(Self {
            text_blob,
            ari_keys,
            ari_entries,
            nasi_keys,
            nasi_entries,
            overlay_ari: HashMap::new(),
            overlay_nasi: HashMap::new(),
            freq: FreqTable::empty(),
            colloc: CollocTable::empty(),
            sem: SemTable::empty(),
            english: EnglishLexicon::empty(),
            ja_en: JaEnLexicon::empty(),
            emoji: EmojiLexicon::empty(),
            total_entries,
            extra_entries: 0,
            label: path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
        })
    }

    pub fn load_utf8(path: &Path) -> io::Result<Self> {
        let f = File::open(path)?;
        let reader = BufReader::new(f);
        let mut dict = Self {
            text_blob: Vec::with_capacity(16 * 1024 * 1024),
            label: path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
            ..Default::default()
        };
        dict.load_from_reader(reader)?;
        Ok(dict)
    }

    pub fn from_str_skk(text: &str) -> Self {
        let mut dict = Self {
            label: "inline".to_string(),
            ..Default::default()
        };
        let _ = dict.load_from_reader(io::Cursor::new(text.as_bytes()));
        dict
    }

    /// コーパス頻度テーブル (`SZNG0001`) をロードして辞書に紐付ける。
    pub fn load_freq_szng(&mut self, path: &Path) -> io::Result<usize> {
        self.freq = FreqTable::load_szng(path)?;
        Ok(self.freq.num_unigrams())
    }

    /// TSV 頻度テーブルをロードして辞書に紐付ける。
    pub fn load_freq_tsv(&mut self, path: &Path) -> io::Result<usize> {
        self.freq = FreqTable::load_tsv(path)?;
        Ok(self.freq.num_unigrams())
    }

    /// 長距離スキップ共起 PPMI テーブル (`SZCL0001`) をロードする。
    pub fn load_colloc_szcl(&mut self, path: &Path) -> io::Result<usize> {
        self.colloc = CollocTable::load_from_file(path)?;
        Ok(self.colloc.len())
    }

    /// ゼロスパース事前学習日本語セマンティックベクトル表 (`SZSM0001`) をロードする。
    pub fn load_sem_szsm(&mut self, path: &Path) -> io::Result<usize> {
        self.sem = SemTable::load_szsm(path)?;
        Ok(self.sem.len())
    }

    /// ユーザー辞書にエントリを追加（再学習なしで即座に候補へ反映）。
    pub fn add_user_word(&mut self, reading: &str, surface: &str, annotation: Option<&str>) {
        let reading = reading.trim();
        let surface = surface.trim();
        if reading.is_empty() || surface.is_empty() {
            return;
        }
        let target = if is_explicit_okuri_key(reading) {
            &mut self.overlay_ari
        } else {
            &mut self.overlay_nasi
        };
        let list = target.entry(reading.to_string()).or_default();
        if let Some(pos) = list.iter().position(|e| e.surface == surface) {
            let mut item = list.remove(pos);
            item.is_user = true;
            list.insert(0, item);
        } else {
            list.insert(
                0,
                OverlayEntry {
                    surface: surface.to_string(),
                    annotation: annotation.map(String::from),
                    is_user: true,
                },
            );
            self.extra_entries += 1;
        }
    }

    /// ユーザー辞書からエントリを削除する（`X` パージ用）。
    pub fn remove_user_word(&mut self, reading: &str, surface: &str) -> bool {
        let reading = reading.trim();
        let surface = surface.trim();
        let target = if is_explicit_okuri_key(reading) {
            &mut self.overlay_ari
        } else {
            &mut self.overlay_nasi
        };
        if let Some(list) = target.get_mut(reading) {
            let before = list.len();
            list.retain(|e| !(e.is_user && e.surface == surface));
            let removed = before - list.len();
            if list.is_empty() {
                target.remove(reading);
            }
            if removed > 0 {
                self.extra_entries = self.extra_entries.saturating_sub(removed);
                return true;
            }
        }
        false
    }

    /// 動的補完（前方一致サジェスト）: `prefix` より長い読みの見出しを高速二分探索で返す。
    /// 戻り値は `(reading, best_surface)` のスコア降順リスト（最大 `limit` 件）。
    pub fn prefix_completions(&self, prefix: &str, limit: usize) -> Vec<(String, String)> {
        if prefix.chars().count() < 2 || limit == 0 {
            return Vec::new();
        }
        let mut cands: Vec<(f32, String, String)> = Vec::new();

        // 1. ユーザー辞書オーバーレイを最優先
        for (k, entries) in &self.overlay_nasi {
            if k.len() > prefix.len() && k.starts_with(prefix) {
                if let Some(first) = entries.first() {
                    let boost = if first.is_user { 5.0 } else { 2.0 };
                    cands.push((boost, k.clone(), first.surface.clone()));
                }
            }
        }

        // 2. ソート済み `nasi_keys` に対する O(log N) 二分探索
        let p_bytes = prefix.as_bytes();
        let start = self.nasi_keys.partition_point(|span| {
            let ks = &self.text_blob[span.key_off as usize..(span.key_off as usize + span.key_len as usize)];
            ks < p_bytes
        });
        let scan_cap = 96usize;
        for span in self.nasi_keys.iter().skip(start).take(scan_cap) {
            let ks = &self.text_blob[span.key_off as usize..(span.key_off as usize + span.key_len as usize)];
            if !ks.starts_with(p_bytes) {
                break;
            }
            if ks.len() == p_bytes.len() {
                continue;
            }
            let Ok(key_str) = std::str::from_utf8(ks) else {
                continue;
            };
            let es = span.entry_start as usize;
            let ec = span.entry_count as usize;
            if ec == 0 || es >= self.nasi_entries.len() {
                continue;
            }
            let e = &self.nasi_entries[es];
            let s_bytes = &self.text_blob[e.surf_off as usize..(e.surf_off as usize + e.surf_len as usize)];
            let Ok(surf) = std::str::from_utf8(s_bytes) else {
                continue;
            };
            if surf.contains('&') || surf.contains('<') || surf.contains('>') {
                continue;
            }
            let freq = self.freq.exact_unigram(surf);
            // 頻度・候補数（定番読み）が高く、かつ長すぎない語を優先
            let entry_bonus = if ec >= 2 { 0.15 } else { 0.0 };
            let len_pen = 0.04 * (key_str.chars().count().saturating_sub(prefix.chars().count()) as f32);
            cands.push((freq + entry_bonus - len_pen, key_str.to_string(), surf.to_string()));
        }

        cands.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut out = Vec::with_capacity(limit);
        for (_, r, s) in cands {
            if !out.iter().any(|(_, os)| os == &s) {
                out.push((r, s));
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    /// 拡張 SKK 辞書（システム拡張: `is_user=false`）を追加ロードする。
    pub fn load_extra_skk(&mut self, path: &Path) -> io::Result<usize> {
        self.load_overlay_skk(path, false)
    }

    /// ユーザー SKK 辞書（個人辞書: `is_user=true`）を追加ロードする。
    pub fn load_user_skk(&mut self, path: &Path) -> io::Result<usize> {
        self.load_overlay_skk(path, true)
    }

    fn load_overlay_skk(&mut self, path: &Path, is_user: bool) -> io::Result<usize> {
        let f = File::open(path)?;
        let reader = BufReader::new(f);
        let mut added = 0usize;
        let mut in_ari = false;
        for line in reader.lines() {
            let line = line?;
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with(";;") {
                let low = line.to_ascii_lowercase();
                if low.contains("okuri-ari entries") {
                    in_ari = true;
                } else if low.contains("okuri-nasi entries") {
                    in_ari = false;
                }
                continue;
            }
            let Some((key, body)) = line.split_once(' ') else {
                continue;
            };
            let key = key.trim();
            let body = body.trim();
            if key.is_empty() || !body.starts_with('/') {
                continue;
            }
            let target = if in_ari || is_explicit_okuri_key(key) {
                &mut self.overlay_ari
            } else {
                &mut self.overlay_nasi
            };
            let list = target.entry(key.to_string()).or_default();
            for raw in body.trim_matches('/').split('/') {
                if raw.is_empty() || raw.starts_with('[') || raw == "]" {
                    continue;
                }
                let raw = raw.trim_end_matches(']');
                let (surf, ann) = match raw.split_once(';') {
                    Some((s, a)) => (s.trim(), Some(a.trim()).filter(|x| !x.is_empty())),
                    None => (raw.trim(), None),
                };
                if surf.is_empty() || (surf.starts_with('(') && surf.ends_with(')')) {
                    continue;
                }
                if !list.iter().any(|e| e.surface == surf) {
                    list.push(OverlayEntry {
                        surface: surf.to_string(),
                        annotation: ann.map(String::from),
                        is_user,
                    });
                    added += 1;
                }
            }
        }
        self.extra_entries += added;
        Ok(added)
    }

    #[inline]
    pub fn estimated_memory_bytes(&self) -> usize {
        self.text_blob.len()
            + (self.ari_keys.len() + self.nasi_keys.len()) * std::mem::size_of::<KeySpan>()
            + (self.ari_entries.len() + self.nasi_entries.len())
                * std::mem::size_of::<CompactEntry>()
            + self.freq.memory_bytes()
            + self.colloc.memory_bytes()
    }

    #[inline]
    fn blob_str(&self, off: u32, len: u16) -> &str {
        let s = off as usize;
        let e = s + len as usize;
        std::str::from_utf8(&self.text_blob[s..e]).unwrap_or("")
    }

    #[inline]
    fn entry_surface(&self, e: &CompactEntry) -> &str {
        self.blob_str(e.surf_off, e.surf_len)
    }

    #[inline]
    fn entry_cond_okuri(&self, e: &CompactEntry) -> Option<&str> {
        if e.cond_len == 0 {
            None
        } else {
            Some(self.blob_str(e.surf_off + e.surf_len as u32, e.cond_len))
        }
    }

    #[inline]
    fn entry_annotation(&self, e: &CompactEntry) -> Option<&str> {
        if e.ann_off == u32::MAX || e.ann_len == 0 {
            None
        } else {
            Some(self.blob_str(e.ann_off, e.ann_len))
        }
    }

    #[inline]
    fn lookup_ari(&self, key: &str) -> Option<&[CompactEntry]> {
        let idx = self
            .ari_keys
            .binary_search_by(|k| self.blob_str(k.key_off, k.key_len).cmp(key))
            .ok()?;
        let sp = self.ari_keys[idx];
        let s = sp.entry_start as usize;
        Some(&self.ari_entries[s..s + sp.entry_count as usize])
    }

    #[inline]
    fn lookup_nasi(&self, key: &str) -> Option<&[CompactEntry]> {
        let idx = self
            .nasi_keys
            .binary_search_by(|k| self.blob_str(k.key_off, k.key_len).cmp(key))
            .ok()?;
        let sp = self.nasi_keys[idx];
        let s = sp.entry_start as usize;
        Some(&self.nasi_entries[s..s + sp.entry_count as usize])
    }

    /// `ari_keys` から `reading + [a-z]` に一致する語幹エントリを二分探索1回で列挙する。
    /// 例: `reading = "さが"` → `さがs` (`/探/捜/`) を引き、語幹単漢字 `探`/`捜` を救済する。
    fn collect_ari_stem_kanji(
        &self,
        reading: &str,
        seen: &mut FastStrSet,
        out: &mut Vec<Candidate>,
    ) {
        let start = self
            .ari_keys
            .partition_point(|k| self.blob_str(k.key_off, k.key_len) < reading);
        let r_len = reading.len();
        for sp in &self.ari_keys[start..] {
            let key = self.blob_str(sp.key_off, sp.key_len);
            if !key.starts_with(reading) {
                break;
            }
            let suffix = &key[r_len..];
            if suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_lowercase() {
                let s = sp.entry_start as usize;
                for e in &self.ari_entries[s..s + sp.entry_count as usize] {
                    if e.cond_len > 0 {
                        continue;
                    }
                    let surf = self.entry_surface(e);
                    if !surf.chars().any(is_cjk_ideograph) {
                        continue;
                    }
                    if seen.insert(surf) {
                        let ann_opt = self.entry_annotation(e);
                        let kind = infer_nasi_kind(surf, ann_opt);
                        let fp = self.freq.freq_prior(surf, surf);
                        // 語幹のみ補完は通常の送りなしより控えめな dict_prior にする
                        out.push(Candidate {
                            surface: surf.to_string(),
                            stem: surf.to_string(),
                            okuri: None,
                            reading: reading.to_string(),
                            annotation: ann_opt.map(String::from),
                            dict_prior: rank_to_prior(e.rank as usize) * 0.55,
                            freq_prior: fp,
                            is_explicit_okuri: false,
                            source: CandidateSource::SystemDict,
                            kind,
                        });
                    }
                }
            }
        }
    }

    fn push_str(blob: &mut Vec<u8>, s: &str) -> (u32, u16) {
        let off = blob.len() as u32;
        let bytes = s.as_bytes();
        let len = bytes.len().min(u16::MAX as usize);
        blob.extend_from_slice(&bytes[..len]);
        (off, len as u16)
    }

    fn load_from_reader<R: BufRead>(&mut self, mut reader: R) -> io::Result<()> {
        let mut raw_ari: Vec<(u32, u16, CompactEntry)> = Vec::with_capacity(64_000);
        let mut raw_nasi: Vec<(u32, u16, CompactEntry)> = Vec::with_capacity(512_000);
        let mut line_buf = String::with_capacity(512);
        let mut in_okuri_ari = false;

        loop {
            line_buf.clear();
            if reader.read_line(&mut line_buf)? == 0 {
                break;
            }
            let line = line_buf.trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with(";;") {
                let lower = line.to_ascii_lowercase();
                if lower.contains("okuri-ari entries") {
                    in_okuri_ari = true;
                } else if lower.contains("okuri-nasi entries") {
                    in_okuri_ari = false;
                }
                continue;
            }
            let Some((reading, blob_str)) = line.split_once(' ') else {
                continue;
            };
            let reading = reading.trim();
            let blob_str = blob_str.trim();
            if reading.is_empty() || reading.len() > u16::MAX as usize || !blob_str.starts_with('/') {
                continue;
            }
            let is_ari = in_okuri_ari || is_explicit_okuri_key(reading);
            let (key_off, key_len) = Self::push_str(&mut self.text_blob, reading);
            let dst = if is_ari { &mut raw_ari } else { &mut raw_nasi };

            let mut active_cond_okuri: Option<String> = None;
            for raw_item in blob_str.trim_matches('/').split('/') {
                if raw_item.is_empty() {
                    continue;
                }
                if let Some(after_open) = raw_item.strip_prefix('[') {
                    if after_open.ends_with(']') {
                        active_cond_okuri = None;
                    } else if !after_open.is_empty() {
                        active_cond_okuri = Some(after_open.to_string());
                    }
                    continue;
                }
                let (item_str, close_after) = if active_cond_okuri.is_some() {
                    if raw_item == "]" {
                        active_cond_okuri = None;
                        continue;
                    }
                    if let Some(stripped) = raw_item.strip_suffix(']') {
                        (stripped, true)
                    } else {
                        (raw_item, false)
                    }
                } else {
                    (raw_item, false)
                };
                let cur_cond = active_cond_okuri.clone();
                if close_after {
                    active_cond_okuri = None;
                }
                let (surf, ann) = match item_str.split_once(';') {
                    Some((s, a)) => {
                        let a = a.trim();
                        (s.trim(), if a.is_empty() { None } else { Some(a) })
                    }
                    None => (item_str.trim(), None),
                };
                if surf.is_empty()
                    || surf.len() > u16::MAX as usize
                    || (surf.starts_with('(') && surf.ends_with(')'))
                {
                    continue;
                }
                let (surf_off, surf_len) = Self::push_str(&mut self.text_blob, surf);
                let cond_len = if let Some(ref c) = cur_cond {
                    let (_, cl) = Self::push_str(&mut self.text_blob, c);
                    cl
                } else {
                    0u16
                };
                let (ann_off, ann_len) = if let Some(a) = ann {
                    Self::push_str(&mut self.text_blob, a)
                } else {
                    (u32::MAX, 0u16)
                };
                dst.push((
                    key_off,
                    key_len,
                    CompactEntry {
                        surf_off,
                        surf_len,
                        cond_len,
                        ann_off,
                        ann_len,
                        rank: 0,
                    },
                ));
            }
        }

        let (ari_keys, ari_entries) = Self::compact_group(&self.text_blob, raw_ari);
        let (nasi_keys, nasi_entries) = Self::compact_group(&self.text_blob, raw_nasi);
        self.total_entries = ari_entries.len() + nasi_entries.len();
        self.ari_keys = ari_keys;
        self.ari_entries = ari_entries;
        self.nasi_keys = nasi_keys;
        self.nasi_entries = nasi_entries;
        self.text_blob.shrink_to_fit();
        Ok(())
    }

    fn compact_group(
        blob: &[u8],
        mut raw: Vec<(u32, u16, CompactEntry)>,
    ) -> (Vec<KeySpan>, Vec<CompactEntry>) {
        if raw.is_empty() {
            return (Vec::new(), Vec::new());
        }
        raw.sort_by(|a, b| {
            let sa = &blob[a.0 as usize..a.0 as usize + a.1 as usize];
            let sb = &blob[b.0 as usize..b.0 as usize + b.1 as usize];
            sa.cmp(sb)
        });

        let mut keys: Vec<KeySpan> = Vec::with_capacity(raw.len() / 2);
        let mut entries: Vec<CompactEntry> = Vec::with_capacity(raw.len());
        let mut i = 0usize;
        while i < raw.len() {
            let (k_off, k_len, _) = raw[i];
            let k_slice = &blob[k_off as usize..k_off as usize + k_len as usize];
            let entry_start = entries.len() as u32;
            let mut j = i;
            while j < raw.len() {
                let (o2, l2, _) = raw[j];
                if &blob[o2 as usize..o2 as usize + l2 as usize] != k_slice {
                    break;
                }
                let mut e = raw[j].2;
                let es = &blob[e.surf_off as usize..e.surf_off as usize + e.surf_len as usize];
                let ec = &blob[(e.surf_off + e.surf_len as u32) as usize
                    ..(e.surf_off + e.surf_len as u32 + e.cond_len as u32) as usize];
                let dup = entries[entry_start as usize..].iter().any(|prev| {
                    let ps = &blob
                        [prev.surf_off as usize..prev.surf_off as usize + prev.surf_len as usize];
                    let pc = &blob[(prev.surf_off + prev.surf_len as u32) as usize
                        ..(prev.surf_off + prev.surf_len as u32 + prev.cond_len as u32) as usize];
                    ps == es && pc == ec
                });
                if !dup && (entries.len() - entry_start as usize) < u16::MAX as usize {
                    e.rank = (entries.len() - entry_start as usize) as u16;
                    entries.push(e);
                }
                j += 1;
            }
            let cnt = (entries.len() - entry_start as usize) as u16;
            if cnt > 0 {
                keys.push(KeySpan {
                    key_off: k_off,
                    key_len: k_len,
                    entry_count: cnt,
                    entry_start,
                });
            }
            i = j;
        }
        keys.shrink_to_fit();
        entries.shrink_to_fit();
        (keys, entries)
    }

    /// SKK（送り明示 / 厳密送りなし）および送り省略モードの統一候補生成。
    pub fn generate_candidates(
        &self,
        reading: &str,
        okuri: Option<&str>,
        allow_implicit_okuri: bool,
        max_candidates: usize,
    ) -> Vec<Candidate> {
        let reading = reading.trim();
        let okuri = okuri.map(str::trim).filter(|s| !s.is_empty());
        if reading.is_empty() || max_candidates == 0 {
            return Vec::new();
        }

        let has_freq = !self.freq.is_empty();
        let mut pool: Vec<Candidate> = Vec::with_capacity(max_candidates.min(128));
        let mut seen = FastStrSet::new();

        // 1. 明示送りあり: reading + okuri（例: reading="おく", okuri=Some("り")）
        if let Some(tail) = okuri {
            let stem_reading = if is_explicit_okuri_key(reading) {
                &reading[..reading.len() - 1]
            } else {
                reading
            };
            let heads = if is_explicit_okuri_key(reading) {
                vec![reading.chars().last().unwrap()]
            } else {
                let mut hs = valid_okuri_heads(stem_reading, tail);
                if let Some(first_ch) = tail.chars().next()
                    && let Some(h) = kana_to_okuri_head(first_ch)
                    && !hs.contains(&h)
                {
                    hs.push(h);
                }
                hs
            };

            let full_reading = format!("{stem_reading}{tail}");
            for head in heads {
                let skk_key = format!("{stem_reading}{head}");
                if let Some(ov) = self.overlay_ari.get(&skk_key) {
                    for (idx, ue) in ov.iter().enumerate() {
                        let surface = format!("{}{tail}", ue.surface);
                        if seen.insert(&surface) {
                            let fp = self.freq.freq_prior(&surface, &ue.surface);
                            pool.push(Candidate {
                                surface,
                                stem: ue.surface.clone(),
                                okuri: Some(tail.to_string()),
                                reading: full_reading.clone(),
                                annotation: ue.annotation.clone(),
                                dict_prior: rank_to_prior(idx),
                                freq_prior: fp,
                                is_explicit_okuri: true,
                                source: if ue.is_user {
                                    CandidateSource::UserDict
                                } else {
                                    CandidateSource::SystemDict
                                },
                                kind: CandidateKind::OkuriAri,
                            });
                        }
                    }
                }
                if let Some(entries) = self.lookup_ari(&skk_key) {
                    for pass in 0..2 {
                        for e in entries {
                            if pass == 0 {
                                let Some(req) = self.entry_cond_okuri(e) else {
                                    continue;
                                };
                                if !tail.starts_with(req) {
                                    continue;
                                }
                            } else if e.cond_len > 0 {
                                continue;
                            }
                            let stem_surf = self.entry_surface(e);
                            let ann_opt = self.entry_annotation(e);
                            if pass == 1 && annotation_conflicts_with_okuri(stem_surf, ann_opt, tail)
                            {
                                continue;
                            }
                            let surface = format!("{stem_surf}{tail}");
                            if seen.insert(&surface) {
                                let fp = self.freq.freq_prior(&surface, stem_surf);
                                pool.push(Candidate {
                                    surface,
                                    stem: stem_surf.to_string(),
                                    okuri: Some(tail.to_string()),
                                    reading: full_reading.clone(),
                                    annotation: ann_opt.map(String::from),
                                    dict_prior: rank_to_prior(e.rank as usize),
                                    freq_prior: fp,
                                    is_explicit_okuri: true,
                                    source: CandidateSource::SystemDict,
                                    kind: CandidateKind::OkuriAri,
                                });
                            }
                        }
                    }
                }
            }
            return finalize_pool(pool, has_freq, max_candidates);
        }

        // 2. 明示 SKK キー文字列（例: "おくr"、送り文字列は未指定）
        if is_explicit_okuri_key(reading) {
            if let Some(ov) = self.overlay_ari.get(reading) {
                for (idx, ue) in ov.iter().enumerate() {
                    if seen.insert(&ue.surface) {
                        let fp = self.freq.freq_prior(&ue.surface, &ue.surface);
                        pool.push(Candidate {
                            surface: ue.surface.clone(),
                            stem: ue.surface.clone(),
                            okuri: None,
                            reading: reading.to_string(),
                            annotation: ue.annotation.clone(),
                            dict_prior: rank_to_prior(idx),
                            freq_prior: fp,
                            is_explicit_okuri: true,
                            source: if ue.is_user {
                                CandidateSource::UserDict
                            } else {
                                CandidateSource::SystemDict
                            },
                            kind: CandidateKind::OkuriAri,
                        });
                    }
                }
            }
            if let Some(entries) = self.lookup_ari(reading) {
                for e in entries {
                    if e.cond_len > 0 {
                        continue;
                    }
                    let surf = self.entry_surface(e);
                    if seen.insert(surf) {
                        let fp = self.freq.freq_prior(surf, surf);
                        pool.push(Candidate {
                            surface: surf.to_string(),
                            stem: surf.to_string(),
                            okuri: None,
                            reading: reading.to_string(),
                            annotation: self.entry_annotation(e).map(String::from),
                            dict_prior: rank_to_prior(e.rank as usize),
                            freq_prior: fp,
                            is_explicit_okuri: true,
                            source: CandidateSource::SystemDict,
                            kind: CandidateKind::OkuriAri,
                        });
                    }
                }
            }
            return finalize_pool(pool, has_freq, max_candidates);
        }

        // 3. オーバーレイ辞書（ユーザー辞書 / 拡張辞書・送りなし）
        if let Some(ov) = self.overlay_nasi.get(reading) {
            for (idx, ue) in ov.iter().enumerate() {
                if seen.insert(&ue.surface) {
                    let fp = self.freq.freq_prior(&ue.surface, &ue.surface);
                    let kind = infer_nasi_kind(&ue.surface, ue.annotation.as_deref());
                    pool.push(Candidate {
                        surface: ue.surface.clone(),
                        stem: ue.surface.clone(),
                        okuri: None,
                        reading: reading.to_string(),
                        annotation: ue.annotation.clone(),
                        dict_prior: rank_to_prior(idx),
                        freq_prior: fp,
                        is_explicit_okuri: false,
                        source: if ue.is_user {
                            CandidateSource::UserDict
                        } else {
                            CandidateSource::SystemDict
                        },
                        kind,
                    });
                }
            }
        }

        // 4. 送り省略モード時の自動展開（送りあり活用 ＋ 形容動詞「な/に」＋ 語幹単漢字救済）
        let mut okuri_cands: Vec<Candidate> = Vec::new();
        let mut stem_cands: Vec<Candidate> = Vec::new();
        if allow_implicit_okuri {
            for (stem, tail, skk_key) in okuri_split_candidates(reading) {
                if let Some(ov) = self.overlay_ari.get(&skk_key) {
                    for (idx, ue) in ov.iter().enumerate() {
                        let surface = format!("{}{tail}", ue.surface);
                        if seen.insert(&surface) {
                            let fp = self.freq.freq_prior(&surface, &ue.surface);
                            okuri_cands.push(Candidate {
                                surface,
                                stem: ue.surface.clone(),
                                okuri: Some(tail.clone()),
                                reading: reading.to_string(),
                                annotation: ue.annotation.clone(),
                                dict_prior: rank_to_prior(idx),
                                freq_prior: fp,
                                is_explicit_okuri: false,
                                source: if ue.is_user {
                                    CandidateSource::UserDict
                                } else {
                                    CandidateSource::SystemDict
                                },
                                kind: CandidateKind::OkuriAri,
                            });
                        }
                    }
                }
                let Some(entries) = self.lookup_ari(&skk_key) else {
                    continue;
                };
                for pass in 0..2 {
                    for e in entries {
                        if pass == 0 {
                            let Some(req) = self.entry_cond_okuri(e) else {
                                continue;
                            };
                            if !tail.starts_with(req) {
                                continue;
                            }
                        } else if e.cond_len > 0 {
                            continue;
                        }
                        let stem_surf = self.entry_surface(e);
                        let ann_opt = self.entry_annotation(e);
                        if pass == 1 && annotation_conflicts_with_okuri(stem_surf, ann_opt, &tail) {
                            continue;
                        }
                        if !stem_surf
                            .chars()
                            .any(|c| is_cjk_ideograph(c) || is_katakana(c))
                        {
                            continue;
                        }
                        let surface = format!("{stem_surf}{tail}");
                        if seen.insert(&surface) {
                            let stem_chars = stem.chars().count();
                            let bonus = if stem_chars >= 2 { 0.05 } else { 0.0 };
                            let fp = self.freq.freq_prior(&surface, stem_surf);
                            okuri_cands.push(Candidate {
                                surface,
                                stem: stem_surf.to_string(),
                                okuri: Some(tail.clone()),
                                reading: reading.to_string(),
                                annotation: ann_opt.map(String::from),
                                dict_prior: (rank_to_prior(e.rank as usize) + bonus).min(1.0),
                                freq_prior: fp,
                                is_explicit_okuri: false,
                                source: CandidateSource::SystemDict,
                                kind: CandidateKind::OkuriAri,
                            });
                        }
                    }
                }
            }

            // 形容動詞・単文節末尾（例: きゅうげきな -> 急激な, ゆたかな -> 豊かな）
            if reading.chars().count() >= 3 {
                for tail in ["な", "に"] {
                    if let Some(stem_reading) = reading.strip_suffix(tail)
                        && stem_reading.chars().count() >= 2
                        && let Some(entries) = self.lookup_nasi(stem_reading)
                    {
                        for e in entries.iter().take(12) {
                            let stem_surf = self.entry_surface(e);
                            if stem_surf.chars().count() < 2
                                || !stem_surf
                                    .chars()
                                    .any(|c| is_cjk_ideograph(c) || is_katakana(c))
                            {
                                continue;
                            }
                            let surface = format!("{stem_surf}{tail}");
                            if seen.insert(&surface) {
                                let fp = self.freq.freq_prior(&surface, stem_surf);
                                okuri_cands.push(Candidate {
                                    surface,
                                    stem: stem_surf.to_string(),
                                    okuri: Some(tail.to_string()),
                                    reading: reading.to_string(),
                                    annotation: self.entry_annotation(e).map(String::from),
                                    dict_prior: rank_to_prior(e.rank as usize) * 0.85,
                                    freq_prior: fp,
                                    is_explicit_okuri: false,
                                    source: CandidateSource::SystemDict,
                                    kind: CandidateKind::OkuriAri,
                                });
                            }
                        }
                    }
                }
            }

            // 送りあり語幹の漢字単体救済（例: さが -> 探, ひた -> 浸, かく -> 隠）
            if reading.chars().all(is_hiragana) && reading.chars().count() <= 5 {
                self.collect_ari_stem_kanji(reading, &mut seen, &mut stem_cands);
            }
        }

        // 5. システム辞書（送りなし）
        let mut nasi_cands: Vec<Candidate> = Vec::new();
        if let Some(entries) = self.lookup_nasi(reading) {
            for e in entries {
                let surf = self.entry_surface(e);
                if seen.insert(surf) {
                    let ann_opt = self.entry_annotation(e);
                    let kind = infer_nasi_kind(surf, ann_opt);
                    let source = if kind == CandidateKind::ProperNoun {
                        CandidateSource::DomainDict
                    } else {
                        CandidateSource::SystemDict
                    };
                    let fp = self.freq.freq_prior(surf, surf);
                    nasi_cands.push(Candidate {
                        surface: surf.to_string(),
                        stem: surf.to_string(),
                        okuri: None,
                        reading: reading.to_string(),
                        annotation: ann_opt.map(String::from),
                        dict_prior: rank_to_prior(e.rank as usize),
                        freq_prior: fp,
                        is_explicit_okuri: false,
                        source,
                        kind,
                    });
                }
            }
        }

        // 5b. 口語語尾の促音タイポ救済（例: とめっちゃた -> 止めちゃった, いっちゃた -> 行っちゃった, のんじゃた -> 飲んじゃった）
        // 正確な読みで辞書・送り候補が 0 件のときだけ発火するため、正常入力への影響とレイテンシ増加はゼロ。
        if allow_implicit_okuri
            && pool.is_empty()
            && nasi_cands.is_empty()
            && okuri_cands.is_empty()
            && reading.chars().count() >= 4
            && reading.chars().all(is_hiragana)
        {
            for rw in colloquial_typo_rewrites(reading) {
                for (stem, tail, skk_key) in okuri_split_candidates(&rw) {
                    if let Some(ov) = self.overlay_ari.get(&skk_key) {
                        for (idx, ue) in ov.iter().enumerate() {
                            let surface = format!("{}{tail}", ue.surface);
                            if seen.insert(&surface) {
                                let fp = self.freq.freq_prior(&surface, &ue.surface);
                                okuri_cands.push(Candidate {
                                    surface,
                                    stem: ue.surface.clone(),
                                    okuri: Some(tail.clone()),
                                    reading: reading.to_string(),
                                    annotation: ue
                                        .annotation
                                        .clone()
                                        .or_else(|| Some("口語補正".to_string())),
                                    dict_prior: rank_to_prior(idx),
                                    freq_prior: fp,
                                    is_explicit_okuri: false,
                                    source: if ue.is_user {
                                        CandidateSource::UserDict
                                    } else {
                                        CandidateSource::SystemDict
                                    },
                                    kind: CandidateKind::OkuriAri,
                                });
                            }
                        }
                    }
                    let Some(entries) = self.lookup_ari(&skk_key) else {
                        continue;
                    };
                    for pass in 0..2 {
                        for e in entries {
                            if pass == 0 {
                                let Some(req) = self.entry_cond_okuri(e) else {
                                    continue;
                                };
                                if !tail.starts_with(req) {
                                    continue;
                                }
                            } else if e.cond_len > 0 {
                                continue;
                            }
                            let stem_surf = self.entry_surface(e);
                            let ann_opt = self.entry_annotation(e);
                            if pass == 1
                                && annotation_conflicts_with_okuri(stem_surf, ann_opt, &tail)
                            {
                                continue;
                            }
                            if !stem_surf
                                .chars()
                                .any(|c| is_cjk_ideograph(c) || is_katakana(c))
                            {
                                continue;
                            }
                            let surface = format!("{stem_surf}{tail}");
                            if seen.insert(&surface) {
                                let stem_chars = stem.chars().count();
                                let bonus = if stem_chars >= 2 { 0.05 } else { 0.0 };
                                let fp = self.freq.freq_prior(&surface, stem_surf);
                                okuri_cands.push(Candidate {
                                    surface,
                                    stem: stem_surf.to_string(),
                                    okuri: Some(tail.clone()),
                                    reading: reading.to_string(),
                                    annotation: ann_opt
                                        .map(String::from)
                                        .or_else(|| Some("口語補正".to_string())),
                                    dict_prior: (rank_to_prior(e.rank as usize) + bonus).min(1.0),
                                    freq_prior: fp,
                                    is_explicit_okuri: false,
                                    source: CandidateSource::SystemDict,
                                    kind: CandidateKind::OkuriAri,
                                });
                            }
                        }
                    }
                }
            }
        }
        // 厳密 SKK モードでも送りなし候補が少ない場合（例: 「つよ」->「強」等の語幹変換）は語幹単漢字を救済
        if !allow_implicit_okuri
            && nasi_cands.len() < 8
            && reading.chars().all(is_hiragana)
            && reading.chars().count() <= 4
        {
            self.collect_ari_stem_kanji(reading, &mut seen, &mut stem_cands);
        }

        if has_freq {
            // 頻度テーブルあり: 全候補を集めて頻度＋辞書順位で事前ランキングしてから枠切り（枠落ち防止！）
            pool.extend(nasi_cands);
            pool.extend(okuri_cands);
            pool.extend(stem_cands);
            if reading.chars().all(is_hiragana) {
                if seen.insert(reading) {
                    let fp = self.freq.freq_prior(reading, reading);
                    pool.push(Candidate {
                        surface: reading.to_string(),
                        stem: reading.to_string(),
                        okuri: None,
                        reading: reading.to_string(),
                        annotation: None,
                        dict_prior: 0.05,
                        freq_prior: fp,
                        is_explicit_okuri: false,
                        source: CandidateSource::Fallback,
                        kind: CandidateKind::KanaFallback,
                    });
                }
                let kata = hiragana_to_katakana(reading);
                if kata != reading && seen.insert(&kata) {
                    let fp = self.freq.freq_prior(&kata, &kata);
                    pool.push(Candidate {
                        surface: kata.clone(),
                        stem: kata,
                        okuri: None,
                        reading: reading.to_string(),
                        annotation: None,
                        dict_prior: 0.04,
                        freq_prior: fp,
                        is_explicit_okuri: false,
                        source: CandidateSource::Fallback,
                        kind: CandidateKind::KanaFallback,
                    });
                }
            }
            return finalize_pool(pool, true, max_candidates);
        }

        // 頻度テーブルなし: 従来のインターリーブ（送りなし・送りあり・語幹補完）
        let mut nasi = nasi_cands.into_iter();
        let mut okuri = okuri_cands.into_iter();
        let mut stems = stem_cands.into_iter();
        let mut ni = 0;
        while pool.len() < max_candidates && (nasi.len() + okuri.len() + stems.len() > 0) {
            if let Some(c) = nasi.next() {
                pool.push(c);
                ni += 1;
            }
            if pool.len() < max_candidates && let Some(c) = okuri.next() {
                pool.push(c);
            }
            if pool.len() < max_candidates && (nasi.len() == 0 || ni % 2 == 0)
                && let Some(c) = stems.next()
            {
                pool.push(c);
            }
        }

        if pool.len() < max_candidates && reading.chars().all(is_hiragana) {
            if seen.insert(reading) {
                pool.push(Candidate {
                    surface: reading.to_string(),
                    stem: reading.to_string(),
                    okuri: None,
                    reading: reading.to_string(),
                    annotation: None,
                    dict_prior: 0.05,
                    freq_prior: 0.0,
                    is_explicit_okuri: false,
                    source: CandidateSource::Fallback,
                    kind: CandidateKind::KanaFallback,
                });
            }
            if pool.len() < max_candidates {
                let kata = hiragana_to_katakana(reading);
                if kata != reading && seen.insert(&kata) {
                    pool.push(Candidate {
                        surface: kata.clone(),
                        stem: kata,
                        okuri: None,
                        reading: reading.to_string(),
                        annotation: None,
                        dict_prior: 0.04,
                        freq_prior: 0.0,
                        is_explicit_okuri: false,
                        source: CandidateSource::Fallback,
                        kind: CandidateKind::KanaFallback,
                    });
                }
            }
        }

        pool
    }
}

/// 候補重複排除用のゼロアロケーション 64bit FNV-1a スタックハッシュ集合（360件超のみ `HashSet` へフォールバック）。
struct FastStrSet {
    slots: [u64; 512],
    count: usize,
    overflow: Option<HashSet<String>>,
}

impl FastStrSet {
    #[inline]
    fn new() -> Self {
        Self {
            slots: [0u64; 512],
            count: 0,
            overflow: None,
        }
    }

    #[inline]
    fn insert(&mut self, s: &str) -> bool {
        const FNV_OFFSET: u64 = 0xcbf29ce484222325;
        const FNV_PRIME: u64 = 0x100000001b3;
        let mut h = FNV_OFFSET ^ (s.len() as u64);
        for &b in s.as_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(FNV_PRIME);
        }
        if h == 0 {
            h = 1;
        }
        if self.count < 360 {
            let mut idx = (h as usize) & 511;
            loop {
                let v = self.slots[idx];
                if v == h {
                    return false;
                }
                if v == 0 {
                    self.slots[idx] = h;
                    self.count += 1;
                    return true;
                }
                idx = (idx + 1) & 511;
            }
        }
        // 極端に候補が多い語（360件超）の安全フォールバック
        let mut idx = (h as usize) & 511;
        for _ in 0..512 {
            let v = self.slots[idx];
            if v == h {
                return false;
            }
            if v == 0 {
                break;
            }
            idx = (idx + 1) & 511;
        }
        self.overflow
            .get_or_insert_with(HashSet::new)
            .insert(s.to_string())
    }
}

/// Apply a destination -> source permutation in place, following each cycle once.
pub(crate) fn apply_order(order: &mut [usize], mut swap: impl FnMut(usize, usize)) {
    for start in 0..order.len() {
        let mut i = start;
        loop {
            let next = std::mem::replace(&mut order[i], i);
            if next == start {
                break;
            }
            swap(i, next);
            i = next;
        }
    }
}

fn finalize_pool(mut pool: Vec<Candidate>, has_freq: bool, max_candidates: usize) -> Vec<Candidate> {
    if has_freq {
        let compare = |a: &Candidate, b: &Candidate| {
            pre_rank_score(b).partial_cmp(&pre_rank_score(a)).unwrap_or(std::cmp::Ordering::Equal)
        };
        if pool.len() > max_candidates {
            // Original position breaks ties even across the cutoff, just like stable sort.
            let mut order: Vec<_> = (0..pool.len()).collect();
            let cmp = |&a: &usize, &b: &usize| compare(&pool[a], &pool[b]).then(a.cmp(&b));
            order.select_nth_unstable_by(max_candidates, cmp);
            order[..max_candidates].sort_unstable_by(cmp);
            apply_order(&mut order, |a, b| pool.swap(a, b));
        } else {
            pool.sort_by(compare);
        }
    }
    pool.truncate(max_candidates);
    pool
}

#[inline]
fn pre_rank_score(c: &Candidate) -> f32 {
    let user_boost = if c.source == CandidateSource::UserDict {
        2.0
    } else {
        0.0
    };
    user_boost + 1.4 * c.freq_prior + 0.6 * c.dict_prior
}

#[inline]
pub fn rank_to_prior(rank: usize) -> f32 {
    1.0 / (1.0 + 0.35 * rank as f32)
}

#[inline]
pub fn is_explicit_okuri_key(reading: &str) -> bool {
    let mut chars = reading.chars();
    let Some(last) = chars.next_back() else {
        return false;
    };
    last.is_ascii_lowercase()
        && reading.chars().count() >= 2
        && !reading.chars().next().unwrap().is_ascii()
}

#[inline]
pub fn is_cjk_ideograph(ch: char) -> bool {
    matches!(ch as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x3005)
}

#[inline]
pub fn is_hiragana(ch: char) -> bool {
    matches!(ch as u32, 0x3041..=0x3096 | 0x30FC)
}

#[inline]
pub fn is_katakana(ch: char) -> bool {
    matches!(ch as u32, 0x30A1..=0x30F6)
}

pub fn hiragana_to_katakana(s: &str) -> String {
    s.chars()
        .map(|c| {
            let u = c as u32;
            if (0x3041..=0x3096).contains(&u) {
                char::from_u32(u + 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

fn infer_nasi_kind(surface: &str, annotation: Option<&str>) -> CandidateKind {
    let mut chars = surface.chars();
    if let (Some(ch), None) = (chars.next(), chars.next())
        && is_cjk_ideograph(ch)
    {
        return CandidateKind::SingleKanji;
    }
    if let Some(ann) = annotation
        && (ann.starts_with('[')
            || ann.contains("人名")
            || ann.contains("地名")
            || ann.contains("駅"))
    {
        return CandidateKind::ProperNoun;
    }
    CandidateKind::Word
}

fn annotation_conflicts_with_okuri(
    stem_surface: &str,
    annotation: Option<&str>,
    okuri: &str,
) -> bool {
    let Some(ann) = annotation else {
        return false;
    };
    let Some(okuri_first) = okuri.chars().next() else {
        return false;
    };
    let mut search_from = 0usize;
    while let Some(rel) = ann[search_from..].find(stem_surface) {
        let after_idx = search_from + rel + stem_surface.len();
        if let Some(next_ch) = ann[after_idx..].chars().next()
            && is_hiragana(next_ch)
        {
            let rest = &ann[after_idx..];
            if rest.starts_with("ける")
                || rest.starts_with("げる")
                || rest.starts_with("せる")
                || rest.starts_with("てる")
                || rest.starts_with("ねる")
                || rest.starts_with("べる")
                || rest.starts_with("める")
                || rest.starts_with("れる")
            {
                let is_transitive_or_onbin = rest.starts_with("ける")
                    && (okuri == "か"
                        || okuri == "い"
                        || okuri.starts_with("いて")
                        || okuri.starts_with("いた")
                        || okuri.starts_with("かす")
                        || okuri.starts_with("かし")
                        || okuri.starts_with("かさ")
                        || okuri.starts_with("かせ"));
                if !is_transitive_or_onbin && okuri_first != next_ch {
                    return true;
                }
            }
            if rest.starts_with("きる") && okuri_first != 'き' {
                return true;
            }
            let is_adj_inflection = next_ch == 'い'
                && matches!(
                    okuri,
                    "い" | "く" | "かった" | "かって" | "くて" | "くない" | "ければ" | "さ"
                );
            let is_ichidan_inflection = next_ch == 'る'
                && (okuri.starts_with("て")
                    || okuri.starts_with("た")
                    || okuri.starts_with("ない")
                    || okuri.starts_with("なか")
                    || okuri.starts_with("なきゃ")
                    || okuri.starts_with("なく")
                    || okuri.starts_with("ます")
                    || okuri.starts_with("まし")
                    || okuri.starts_with("られ")
                    || okuri.starts_with("させ")
                    || okuri.starts_with("ちゃ")
                    || okuri.starts_with("とく")
                    || okuri.starts_with("とい")
                    || okuri.starts_with("とけ")
                    || okuri.starts_with("とこ")
                    || okuri == "よう"
                    || okuri == "ろ"
                    || okuri == "よ");
            // イ音便「い」（例: 渇く->渇い, 焚く->焚い, 履く->履い, 捌く->捌い, 泳ぐ->泳い）を明示許可
            let ann_row = kana_to_okuri_head(next_ch);
            let is_i_onbin = okuri == "い" && matches!(ann_row, Some('k') | Some('g'));
            // ワ行五段（例: 合う->合わせて/合わない, 買う->買わない）: 「う」と「わ/い/え/お」は同一行
            let is_wa_godan = matches!(next_ch, 'う' | 'わ' | 'い' | 'え' | 'お')
                && matches!(okuri_first, 'う' | 'わ' | 'い' | 'え' | 'お');
            let is_onbin = is_i_onbin
                || is_wa_godan
                || okuri == "っ"
                || okuri == "ん"
                || okuri.starts_with("いた")
                || okuri.starts_with("いて")
                || okuri.starts_with("いちゃ")
                || okuri.starts_with("いと")
                || okuri.starts_with("いだ")
                || okuri.starts_with("いで")
                || okuri.starts_with("いじゃ")
                || okuri.starts_with("いど")
                || okuri.starts_with("った")
                || okuri.starts_with("って")
                || okuri.starts_with("っちゃ")
                || okuri.starts_with("っと")
                || okuri.starts_with("んだ")
                || okuri.starts_with("んで")
                || okuri.starts_with("んじゃ")
                || okuri.starts_with("んど");
            if !is_adj_inflection
                && !is_ichidan_inflection
                && !is_onbin
                && let (Some(ar), Some(ok_row)) = (ann_row, kana_to_okuri_head(okuri_first))
                && ar != ok_row
            {
                return true;
            }
        }
        search_from = after_idx;
        if search_from >= ann.len() {
            break;
        }
    }
    false
}

pub fn kana_to_okuri_head(ch: char) -> Option<char> {
    match ch {
        'あ' | 'い' | 'う' | 'え' | 'お' => Some('a'),
        'か' | 'き' | 'く' | 'け' | 'こ' => Some('k'),
        'が' | 'ぎ' | 'ぐ' | 'げ' | 'ご' => Some('g'),
        'さ' | 'し' | 'す' | 'せ' | 'そ' => Some('s'),
        'ざ' | 'じ' | 'ず' | 'ぜ' | 'ぞ' => Some('z'),
        'た' | 'ち' | 'つ' | 'て' | 'と' | 'っ' => Some('t'),
        'だ' | 'ぢ' | 'づ' | 'で' | 'ど' => Some('d'),
        'な' | 'に' | 'ぬ' | 'ね' | 'の' | 'ん' => Some('n'),
        'は' | 'ひ' | 'ふ' | 'へ' | 'ほ' => Some('h'),
        'ば' | 'び' | 'ぶ' | 'べ' | 'ぼ' => Some('b'),
        'ま' | 'み' | 'む' | 'め' | 'も' => Some('m'),
        'や' | 'ゆ' | 'よ' => Some('y'),
        'ら' | 'り' | 'る' | 'れ' | 'ろ' => Some('r'),
        'わ' | 'を' => Some('w'),
        _ => None,
    }
}

/// 送り省略入力の分割候補 `(stem, okuri_tail, skk_key)` を返す。
pub fn okuri_split_candidates(reading: &str) -> Vec<(String, String, String)> {
    let chars: Vec<char> = reading.chars().collect();
    if chars.len() < 2 || !chars.iter().all(|&c| is_hiragana(c)) {
        return Vec::new();
    }

    let mut results: Vec<(String, String, String)> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    let max_okuri_len = 8usize.min(chars.len() - 1);
    for okuri_len in 1..=max_okuri_len {
        let stem_len = chars.len() - okuri_len;
        if stem_len == 0 || stem_len > 6 {
            continue;
        }
        let stem: String = chars[..stem_len].iter().collect();
        let okuri: String = chars[stem_len..].iter().collect();

        for head in valid_okuri_heads(&stem, &okuri) {
            let skk_key = format!("{stem}{head}");
            if seen.insert((skk_key.clone(), okuri.clone())) {
                results.push((stem.clone(), okuri.clone(), skk_key));
            }
        }
    }
    results
}

fn colloquial_typo_rewrites(reading: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(stem) = reading.strip_suffix("っちゃた") {
        if !stem.is_empty() {
            // `いっちゃた` -> `いっちゃった` (五段促音便), `とめっちゃた` -> `とめちゃった` (一段/連用形)
            out.push(format!("{stem}っちゃった"));
            out.push(format!("{stem}ちゃった"));
        }
    } else if let Some(stem) = reading.strip_suffix("っちゃて") {
        if !stem.is_empty() {
            out.push(format!("{stem}っちゃって"));
            out.push(format!("{stem}ちゃって"));
        }
    } else if let Some(stem) = reading.strip_suffix("っじゃた") {
        if !stem.is_empty() {
            out.push(format!("{stem}じゃった"));
        }
    } else if let Some(stem) = reading.strip_suffix("っじゃて") {
        if !stem.is_empty() {
            out.push(format!("{stem}じゃって"));
        }
    } else if let Some(stem) = reading.strip_suffix("ちゃた") {
        if !stem.is_empty() {
            out.push(format!("{stem}ちゃった"));
        }
    } else if let Some(stem) = reading.strip_suffix("ちゃて") {
        if !stem.is_empty() {
            out.push(format!("{stem}ちゃって"));
        }
    } else if let Some(stem) = reading.strip_suffix("じゃた") {
        if !stem.is_empty() {
            out.push(format!("{stem}じゃった"));
        }
    } else if let Some(stem) = reading.strip_suffix("じゃて") {
        if !stem.is_empty() {
            out.push(format!("{stem}じゃって"));
        }
    } else if let Some(stem) = reading.strip_suffix("てっる") {
        if !stem.is_empty() {
            out.push(format!("{stem}てる"));
        }
    } else if let Some(stem) = reading.strip_suffix("てった") {
        if !stem.is_empty() {
            out.push(format!("{stem}てた"));
        }
    } else if let Some(stem) = reading.strip_suffix("なっきゃ") {
        if !stem.is_empty() {
            out.push(format!("{stem}なきゃ"));
        }
    }
    out
}

#[inline]
fn is_chau_tail(rest: &str) -> bool {
    matches!(
        rest,
        "う" | "った"
            | "って"
            | "えば"
            | "わない"
            | "わなかった"
            | "います"
            | "いました"
            | "いません"
            | "ってる"
            | "ってた"
            | "ってて"
            | "ってない"
            | "おう"
            | "え"
            | "い"
    )
}

#[inline]
fn is_te_aux_tail(rest: &str) -> bool {
    matches!(
        rest,
        "" | "い"
            | "いる"
            | "いた"
            | "いて"
            | "いない"
            | "いません"
            | "る"
            | "た"
            | "て"
            | "ない"
            | "なかった"
            | "ます"
            | "ました"
            | "ません"
            | "れば"
            | "お"
            | "おく"
            | "おいた"
            | "おいて"
            | "おこう"
            | "おけ"
            | "み"
            | "みる"
            | "みた"
            | "みて"
            | "みない"
            | "みたい"
            | "みよう"
            | "く"
            | "くる"
            | "きた"
            | "きて"
            | "こない"
            | "いく"
            | "いった"
            | "いって"
            | "いかない"
            | "しま"
            | "しまう"
            | "しまった"
            | "しまって"
            | "しまえば"
            | "もらう"
            | "もらった"
            | "もらって"
            | "もらえる"
            | "あげる"
            | "あげた"
            | "あげて"
            | "ほしい"
            | "ほしかった"
            | "くれ"
            | "くれる"
            | "くれた"
            | "くれて"
            | "ある"
            | "あった"
            | "も"
            | "は"
    )
}

#[inline]
fn is_toku_tail(rest: &str) -> bool {
    matches!(rest, "く" | "いた" | "いて" | "こう" | "け" | "かない" | "かなかった")
}

fn is_valid_verb_aux_tail_base(rest: &str) -> bool {
    if let Some(r) = rest.strip_prefix("ちゃ") {
        return is_chau_tail(r);
    }
    if let Some(r) = rest.strip_prefix('て') {
        if is_te_aux_tail(r) {
            return true;
        }
    }
    if let Some(r) = rest.strip_prefix('と') {
        if is_toku_tail(r) {
            return true;
        }
    }
    matches!(
        rest,
        "" | "た"
            | "て"
            | "る"
            | "り"
            | "ら"
            | "っ"
            | "った"
            | "って"
            | "ったり"
            | "ったら"
            | "らない"
            | "らず"
            | "ります"
            | "りました"
            | "ない"
            | "なかっ"
            | "なかった"
            | "なく"
            | "なくて"
            | "なきゃ"
            | "なくちゃ"
            | "ないで"
            | "なそう"
            | "なさそう"
            | "んない"
            | "ます"
            | "まし"
            | "ました"
            | "ません"
            | "まして"
            | "れば"
            | "れる"
            | "れ"
            | "れた"
            | "れて"
            | "れない"
            | "れます"
            | "れました"
            | "られる"
            | "られ"
            | "られた"
            | "られて"
            | "られない"
            | "られます"
            | "られました"
            | "せる"
            | "せ"
            | "せた"
            | "せて"
            | "せない"
            | "せます"
            | "せました"
            | "させる"
            | "させ"
            | "させた"
            | "させて"
            | "させない"
            | "える"
            | "え"
            | "えた"
            | "えて"
            | "えない"
            | "えます"
            | "えました"
            | "める"
            | "め"
            | "めた"
            | "めて"
            | "めない"
            | "めます"
            | "めました"
            | "ける"
            | "け"
            | "けた"
            | "けて"
            | "けない"
            | "けます"
            | "けました"
            | "かる"
            | "かり"
            | "かった"
            | "かって"
            | "からない"
            | "まる"
            | "まり"
            | "まった"
            | "まって"
            | "まらない"
            | "い"
            | "く"
            | "くて"
            | "くない"
            | "ければ"
            | "さ"
            | "しい"
            | "しく"
            | "しくて"
            | "しかった"
            | "しさ"
            | "っぱい"
            | "っぱく"
            | "っぱくて"
            | "っぱなし"
            | "がち"
            | "たい"
            | "たく"
            | "たくない"
            | "たくて"
            | "たかった"
            | "たがる"
            | "そう"
            | "よう"
            | "ず"
            | "ずに"
            | "ぬ"
            | "ん"
            | "う"
            | "ば"
            | "す"
            | "し"
            | "した"
            | "して"
            | "さない"
            | "します"
            | "しました"
            | "せば"
            | "たり"
            | "たら"
            | "ながら"
            | "つつ"
            | "すぎ"
            | "すぎる"
            | "すぎた"
            | "すぎて"
            | "やすい"
            | "やすく"
            | "やすかった"
            | "にくい"
            | "にくく"
            | "にくかった"
            | "かけ"
            | "かける"
            | "かけた"
            | "だす"
            | "だした"
            | "だして"
            | "なおす"
            | "なおした"
            | "おわる"
            | "おわった"
            | "はじめる"
            | "はじめた"
    )
}

fn is_valid_verb_aux_tail(rest: &str) -> bool {
    if is_valid_verb_aux_tail_base(rest) {
        return true;
    }
    // 受身・可能・使役チェーン（例: とめられなかった, たべられちゃった, とめさせちゃった）
    for pfx in ["られ", "させ"] {
        if let Some(r) = rest.strip_prefix(pfx)
            && is_valid_verb_aux_tail_base(r)
        {
            return true;
        }
    }
    for pfx in ["れ", "せ"] {
        if let Some(r) = rest.strip_prefix(pfx)
            && (r.starts_with("ちゃ")
                || r.starts_with("てる")
                || r.starts_with("てた")
                || r.starts_with("てない")
                || r.starts_with("とく")
                || r.starts_with("なきゃ")
                || r == "なかった"
                || r == "たい")
        {
            return true;
        }
    }
    false
}

fn valid_okuri_heads(stem: &str, okuri: &str) -> Vec<char> {
    let is_iku_stem = stem == "い" || stem == "ゆ";
    let short_stem = stem.chars().count() <= 2;

    // 1. 音便系 ＋ 口語縮約（ちゃった / じゃった / てる / とく / どく / てみる / ておく / てしまう 等）
    if okuri == "い" {
        return vec!['k', 'i', 'g', 'w', 'u'];
    }
    if let Some(rest) = okuri.strip_prefix("いた") {
        if matches!(rest, "" | "り" | "ら") {
            return vec!['k', 'i'];
        }
    }
    if let Some(rest) = okuri.strip_prefix("いて") {
        if is_te_aux_tail(rest) {
            return vec!['k', 'i'];
        }
    }
    if let Some(rest) = okuri.strip_prefix("いちゃ") {
        if is_chau_tail(rest) {
            return vec!['k', 'i'];
        }
    }
    if let Some(rest) = okuri.strip_prefix("いと") {
        if is_toku_tail(rest) {
            return vec!['k', 'i'];
        }
    }
    if let Some(rest) = okuri.strip_prefix("いだ") {
        if matches!(rest, "" | "り" | "ら") {
            return vec!['g'];
        }
    }
    if let Some(rest) = okuri.strip_prefix("いで") {
        if is_te_aux_tail(rest) {
            return vec!['g'];
        }
    }
    if let Some(rest) = okuri.strip_prefix("いじゃ") {
        if is_chau_tail(rest) {
            return vec!['g'];
        }
    }
    if let Some(rest) = okuri.strip_prefix("いど") {
        if is_toku_tail(rest) {
            return vec!['g'];
        }
    }
    if okuri == "っ" {
        return if is_iku_stem {
            vec!['r', 't', 'w', 'k']
        } else {
            vec!['r', 't', 'w']
        };
    }
    if let Some(rest) = okuri.strip_prefix("った") {
        if matches!(rest, "" | "り" | "ら") {
            return if is_iku_stem {
                vec!['r', 't', 'w', 'k']
            } else {
                vec!['r', 't', 'w']
            };
        }
    }
    if let Some(rest) = okuri.strip_prefix("って") {
        if is_te_aux_tail(rest) {
            return if is_iku_stem {
                vec!['r', 't', 'w', 'k']
            } else {
                vec!['r', 't', 'w']
            };
        }
    }
    if let Some(rest) = okuri.strip_prefix("っちゃ") {
        if is_chau_tail(rest) {
            return if is_iku_stem {
                vec!['r', 't', 'w', 'k']
            } else {
                vec!['r', 't', 'w']
            };
        }
    }
    if let Some(rest) = okuri.strip_prefix("っと") {
        if is_toku_tail(rest) {
            return if is_iku_stem {
                vec!['r', 't', 'w', 'k']
            } else {
                vec!['r', 't', 'w']
            };
        }
    }
    if okuri == "ん" {
        return vec!['m', 'b', 'n'];
    }
    if let Some(rest) = okuri.strip_prefix("んだ") {
        if matches!(rest, "" | "り" | "ら") {
            return vec!['m', 'b', 'n'];
        }
    }
    if let Some(rest) = okuri.strip_prefix("んで") {
        if is_te_aux_tail(rest) {
            return vec!['m', 'b', 'n'];
        }
    }
    if let Some(rest) = okuri.strip_prefix("んじゃ") {
        if is_chau_tail(rest) {
            return vec!['m', 'b', 'n'];
        }
    }
    if let Some(rest) = okuri.strip_prefix("んど") {
        if is_toku_tail(rest) {
            return vec!['m', 'b', 'n'];
        }
    }

    // 2. 形容詞活用
    match okuri {
        "く" => return vec!['k', 'i'],
        "さ" => return vec!['s', 'i', 'k'],
        "かった" | "かって" | "ければ" | "くない" | "くて" | "くなかった" | "くなっ" => {
            return vec!['i', 'k'];
        }
        "う" | "おう" => return vec!['w', 'u'],
        _ => {}
    }

    // 3. 下一段・ア行/エ段（変えた/替えた/整えた/揃えて/加えて/見えた/超える/変えちゃった 等）
    if let Some(rest) = okuri.strip_prefix('え')
        && is_valid_verb_aux_tail(rest)
    {
        return if rest.is_empty() || rest == "ば" {
            vec!['e', 'w']
        } else {
            vec!['e']
        };
    }

    // 4 & 5. 上一段短語幹（着られる/見られる/診て/似た/出た/見ちゃった/見とく 等）＋ 行ベース生産的活用ルール
    let mut heads: Vec<char> = Vec::with_capacity(2);
    if short_stem
        && !okuri.is_empty()
        && matches!(
            okuri.chars().next(),
            Some('た' | 'て' | 'な' | 'ま' | 'ら' | 'さ' | 'よ' | 'ち' | 'と')
        )
        && is_valid_verb_aux_tail(okuri)
    {
        heads.push('r');
    }

    let mut chars = okuri.chars();
    if let Some(first) = chars.next() {
        let rest = chars.as_str();
        if is_valid_verb_aux_tail(rest)
            && let Some(head) = match first {
                'か' | 'き' | 'け' | 'こ' => Some('k'),
                'が' | 'ぎ' | 'ぐ' | 'げ' | 'ご' => Some('g'),
                'さ' | 'し' | 'す' | 'せ' | 'そ' => Some('s'),
                'ざ' | 'じ' | 'ず' | 'ぜ' | 'ぞ' => Some('z'),
                'た' | 'ち' | 'つ' | 'て' | 'と' => Some('t'),
                'だ' | 'ぢ' | 'づ' | 'で' | 'ど' => Some('d'),
                'な' | 'に' | 'ぬ' | 'ね' | 'の' => Some('n'),
                'ば' | 'び' | 'ぶ' | 'べ' | 'ぼ' => Some('b'),
                'ま' | 'み' | 'む' | 'め' | 'も' => Some('m'),
                'ら' | 'り' | 'る' | 'れ' | 'ろ' => Some('r'),
                'わ' | 'お' => Some('w'),
                'い' if !rest.is_empty() => Some('i'),
                _ => None,
            }
            && !heads.contains(&head)
        {
            heads.push(head);
        }
    }

    heads
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frequency_cutoff_preserves_dictionary_order_on_ties() {
        let dict = SkkDict::from_str_skk("こう /甲/乙/丙/丁/戊/己/庚/辛/壬/癸/\n");
        let mut pool = dict.generate_candidates("こう", None, false, 10);
        for c in &mut pool {
            c.dict_prior = 0.5;
            c.freq_prior = if c.surface == "辛" { 1.0 } else { 0.0 };
        }
        let top = finalize_pool(pool, true, 4);
        assert_eq!(top.iter().map(|c| c.surface.as_str()).collect::<Vec<_>>(), ["辛", "甲", "乙", "丙"]);
    }

    #[test]
    fn explicit_and_implicit_okuri_and_extended_inflections_work() {
        let skk = "\
;; okuri-ari entries.
おくr /送/贈/
はk /掃/吐/捌;在庫が捌ける/履;靴を履く/
かわk /乾/渇;喉が渇く/
たk /炊;飯を炊く/焚;風呂を焚く/
たb /食/
かe /変;態度を変える/替;部品を替える/
うm /生/産/
はg /剥/
あw /合/会/
たr /足/垂/
さがs /探/捜/
;; okuri-nasi entries.
かんじ /漢字/感じ/幹事/
はく /箔/白/
きゅうげき /急激/
";
        let dict = SkkDict::from_str_skk(skk);

        // 1. 厳密 SKK（送り明示）
        let exp = dict.generate_candidates("おく", Some("り"), false, 16);
        let exp_s: Vec<&str> = exp.iter().map(|c| c.surface.as_str()).collect();
        assert_eq!(exp_s, vec!["送り", "贈り"]);
        assert!(exp.iter().all(|c| c.is_explicit_okuri));

        // 2. イ音便「い」（渇い / 焚い / 履い）が誤ブロックされないこと
        let kawai: Vec<String> = dict
            .generate_candidates("かわい", None, true, 16)
            .into_iter()
            .map(|c| c.surface)
            .collect();
        assert!(kawai.contains(&"渇い".to_string()), "got {kawai:?}");

        let tai: Vec<String> = dict
            .generate_candidates("たい", None, true, 16)
            .into_iter()
            .map(|c| c.surface)
            .collect();
        assert!(tai.contains(&"焚い".to_string()), "got {tai:?}");
        assert!(tai.contains(&"炊い".to_string()), "got {tai:?}");

        // 3. 下一段・受身・使役・打消・形容動詞・語幹単漢字
        let check = |r: &str, expect: &str| {
            let cs: Vec<String> = dict
                .generate_candidates(r, None, true, 32)
                .into_iter()
                .map(|c| c.surface)
                .collect();
            assert!(cs.contains(&expect.to_string()), "{r} missing {expect}: {cs:?}");
        };
        check("かえた", "変えた");
        check("かえた", "替えた");
        check("うまれた", "生まれた");
        check("はがれて", "剥がれて");
        check("あわせて", "合わせて");
        check("たりない", "足りない");
        check("きゅうげきな", "急激な");
        check("さが", "探");
        check("たべました", "食べました");
    }

    #[test]
    fn colloquial_verb_chains_and_sokuon_typos_work() {
        let skk = "\
;; okuri-ari entries.
とm /止/留/
たb /食/
いk /行/
のm /飲/
かk /書/
みr /見/
およg /泳/
はなs /話/
";
        let dict = SkkDict::from_str_skk(skk);
        let check = |r: &str, expect: &str| {
            let cs: Vec<String> = dict
                .generate_candidates(r, None, true, 32)
                .into_iter()
                .map(|c| c.surface)
                .collect();
            assert!(cs.contains(&expect.to_string()), "{r} missing {expect}: {cs:?}");
        };
        // Normal colloquial chains
        check("とめちゃった", "止めちゃった");
        check("とめちゃう", "止めちゃう");
        check("とめちゃってる", "止めちゃってる");
        check("とめてる", "止めてる");
        check("とめてた", "止めてた");
        check("とめてない", "止めてない");
        check("とめとく", "止めとく");
        check("とめといた", "止めといた");
        check("とめなきゃ", "止めなきゃ");
        check("とめなくちゃ", "止めなくちゃ");
        check("とめてみる", "止めてみる");
        check("とめておく", "止めておく");
        check("とめてしまった", "止めてしまった");
        check("とめられなかった", "止められなかった");
        check("たべちゃった", "食べちゃった");
        check("たべられちゃった", "食べられちゃった");
        check("いっちゃった", "行っちゃった");
        check("いってる", "行ってる");
        check("いっとく", "行っとく");
        check("のんじゃった", "飲んじゃった");
        check("のんでる", "飲んでる");
        check("のんどく", "飲んどく");
        check("かいちゃった", "書いちゃった");
        check("かいてる", "書いてる");
        check("かいとく", "書いとく");
        check("およいじゃった", "泳いじゃった");
        check("およいどく", "泳いどく");
        check("はなしちゃった", "話しちゃった");
        check("みちゃった", "見ちゃった");
        check("みとく", "見とく");
        // Sokuon typo recovery!
        check("とめっちゃた", "止めちゃった");
        check("とめっちゃて", "止めちゃって");
        check("とめちゃた", "止めちゃった");
        check("たべっちゃた", "食べちゃった");
        check("いっちゃた", "行っちゃった");
        check("のんじゃた", "飲んじゃった");
        check("およいじゃた", "泳いじゃった");
    }
}
