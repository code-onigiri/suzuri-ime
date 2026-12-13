//! ゼロスパース事前学習日本語セマンティックベクトル表 (`SZSM0001`, 64d INT8 AVX2)。
//!
//! `cl-nagoya/ruri-v3-310m` から抽出した約26万語（SKK語彙・動詞語幹＋コーパス内容語）の
//! 64次元 PCA+INT8 単位ベクトルをオープンアドレスハッシュ表で O(1) 検索し、
//! ローカルコーパス未出現の同音異義語・共起ペア（例: `運動会→校庭`, `海岸→高潮`, `防御→砲火`,
//! `寮→退寮`, `ギャラリー→開館`）の意味類似度を `< 3 μs`/クエリ で算出する。

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use crate::colloc::CueList;
use crate::freq::hash_surface;
use crate::simd::dot_f32;

const SEM_MAGIC: &[u8; 8] = b"SZSM0001";
const MAX_SEM_DIM: usize = 64;
const MAX_QUERY_CUES: usize = 12;

#[derive(Debug, Clone, Copy, Default)]
pub struct SemScore {
    /// 近距離左文脈キュー (<=14文字) との最大コサイン類似度
    pub near_max: f32,
    /// 全文脈キュー (<=48文字 + global_context) との最大コサイン類似度
    pub any_max: f32,
    /// 重み付き文脈平均ベクトルとのコサイン類似度
    pub ctx_mean: f32,
}

#[derive(Debug, Clone)]
pub struct SemQueryCache {
    pub dim: usize,
    pub len: usize,
    pub has_near: bool,
    cue_vecs: [[f32; MAX_SEM_DIM]; MAX_QUERY_CUES],
    cue_is_near: [bool; MAX_QUERY_CUES],
    mean_vec: [f32; MAX_SEM_DIM],
}

impl Default for SemQueryCache {
    fn default() -> Self {
        Self {
            dim: 0,
            len: 0,
            has_near: false,
            cue_vecs: [[0.0; MAX_SEM_DIM]; MAX_QUERY_CUES],
            cue_is_near: [false; MAX_QUERY_CUES],
            mean_vec: [0.0; MAX_SEM_DIM],
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SemTable {
    dim: usize,
    num_entries: usize,
    keys: Vec<u64>,
    rows: Vec<u32>,
    mask: usize,
    scales: Vec<f32>,
    vecs: Vec<i8>,
}

impl SemTable {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.num_entries == 0
    }

    pub fn len(&self) -> usize {
        self.num_entries
    }

    pub fn dim(&self) -> usize {
        self.dim
    }

    pub fn memory_bytes(&self) -> usize {
        self.keys.len() * 8
            + self.rows.len() * 4
            + self.scales.len() * 4
            + self.vecs.len()
    }

    pub fn load_szsm(path: &Path) -> io::Result<Self> {
        let f = File::open(path)?;
        let mut r = BufReader::new(f);
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)?;
        if &magic != SEM_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid SZSM0001 magic: {:?}", magic),
            ));
        }
        let mut b4 = [0u8; 4];
        r.read_exact(&mut b4)?;
        let num_entries = u32::from_le_bytes(b4) as usize;
        r.read_exact(&mut b4)?;
        let dim = u32::from_le_bytes(b4) as usize;
        if dim == 0 || dim > MAX_SEM_DIM {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported SZSM dim: {dim}"),
            ));
        }

        let mut h_bytes = vec![0u8; num_entries * 8];
        r.read_exact(&mut h_bytes)?;
        let mut s_bytes = vec![0u8; num_entries * 4];
        r.read_exact(&mut s_bytes)?;
        let mut v_bytes = vec![0u8; num_entries * dim];
        r.read_exact(&mut v_bytes)?;

        let mut scales = Vec::with_capacity(num_entries);
        for ch in s_bytes.chunks_exact(4) {
            scales.push(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
        }
        let vecs: Vec<i8> = v_bytes.into_iter().map(|b| b as i8).collect();

        let cap = ((num_entries * 10 / 6).max(16)).next_power_of_two();
        let mask = cap - 1;
        let mut keys = vec![0u64; cap];
        let mut rows = vec![0u32; cap];

        for (row_idx, ch) in h_bytes.chunks_exact(8).enumerate() {
            let mut k = u64::from_le_bytes([
                ch[0], ch[1], ch[2], ch[3], ch[4], ch[5], ch[6], ch[7],
            ]);
            if k == 0 {
                k = 1;
            }
            let mut idx = (k as usize) & mask;
            loop {
                if keys[idx] == 0 {
                    keys[idx] = k;
                    rows[idx] = row_idx as u32;
                    break;
                }
                if keys[idx] == k {
                    rows[idx] = row_idx as u32;
                    break;
                }
                idx = (idx + 1) & mask;
            }
        }

        Ok(Self {
            dim,
            num_entries,
            keys,
            rows,
            mask,
            scales,
            vecs,
        })
    }

    #[inline]
    fn get_row(&self, key: u64) -> Option<usize> {
        if self.num_entries == 0 {
            return None;
        }
        let k = if key == 0 { 1 } else { key };
        let mut idx = (k as usize) & self.mask;
        loop {
            let slot = self.keys[idx];
            if slot == k {
                return Some(self.rows[idx] as usize);
            }
            if slot == 0 {
                return None;
            }
            idx = (idx + 1) & self.mask;
        }
    }

    #[inline]
    fn dequant_row(&self, row: usize, out: &mut [f32; MAX_SEM_DIM]) {
        let d = self.dim;
        let sc = self.scales[row];
        let src = &self.vecs[row * d..(row + 1) * d];
        for i in 0..d {
            out[i] = (src[i] as f32) * sc;
        }
    }

    /// クエリごとに1回だけ左文脈・文書文脈のキューをデクオンタイズしてスタックキャッシュを構築する。
    pub fn prepare_query(&self, cues: &CueList) -> SemQueryCache {
        let mut cache = SemQueryCache {
            dim: self.dim,
            ..SemQueryCache::default()
        };
        if self.num_entries == 0 || cues.len == 0 {
            return cache;
        }

        let d = self.dim;
        for ci in 0..cues.len {
            if cache.len >= MAX_QUERY_CUES {
                break;
            }
            if let Some(row) = self.get_row(cues.hashes[ci]) {
                let slot = cache.len;
                let is_near = cues.is_near[ci];
                self.dequant_row(row, &mut cache.cue_vecs[slot]);
                cache.cue_is_near[slot] = is_near;
                if is_near {
                    cache.has_near = true;
                }
                let w = if is_near { 1.5f32 } else { 1.0f32 };
                for j in 0..d {
                    cache.mean_vec[j] += w * cache.cue_vecs[slot][j];
                }
                cache.len += 1;
            }
        }

        if cache.len > 0 {
            let norm_sq = dot_f32(&cache.mean_vec[..d], &cache.mean_vec[..d]);
            if norm_sq > 1e-12 {
                let inv = 1.0 / norm_sq.sqrt();
                for j in 0..d {
                    cache.mean_vec[j] *= inv;
                }
            }
        }
        cache
    }

    /// 候補1件の意味類似度 `(near_max, any_max, ctx_mean)` を AVX2 内積で `< 120 ns` 算出する。
    #[inline]
    pub fn score_candidate(&self, cache: &SemQueryCache, surface: &str, stem: &str) -> SemScore {
        if cache.len == 0 || self.num_entries == 0 {
            return SemScore::default();
        }
        let row = self
            .get_row(hash_surface(surface))
            .or_else(|| {
                if stem != surface {
                    self.get_row(hash_surface(stem))
                } else {
                    None
                }
            });
        let Some(row) = row else {
            return SemScore::default();
        };

        let d = self.dim;
        let mut cvec = [0.0f32; MAX_SEM_DIM];
        self.dequant_row(row, &mut cvec);

        let mut near_max = f32::NEG_INFINITY;
        let mut any_max = f32::NEG_INFINITY;
        for i in 0..cache.len {
            let s = dot_f32(&cvec[..d], &cache.cue_vecs[i][..d]);
            if s > any_max {
                any_max = s;
            }
            if cache.cue_is_near[i] && s > near_max {
                near_max = s;
            }
        }
        let ctx_mean = dot_f32(&cvec[..d], &cache.mean_vec[..d]);

        SemScore {
            near_max: if near_max.is_finite() { near_max } else { 0.0 },
            any_max: if any_max.is_finite() { any_max } else { 0.0 },
            ctx_mean,
        }
    }
}
