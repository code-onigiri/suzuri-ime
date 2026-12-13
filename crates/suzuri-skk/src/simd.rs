//! Pure-Rust ゼロ依存 SIMD カーネル（x86_64 AVX2+FMA 動的ディスパッチ + ポータブルフォールバック）。
//!
//! `SZSK0006` の全ホットループ（`dot_f32`, `add_i8_scaled`, `linear_relu`, `linear_plain`）を
//! 8-wide FMA で実行し、NN 推論時間を ~200 μs → ~30–50 μs へ短縮する。

#[inline]
pub fn has_avx2_fma() -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        false
    }
}

#[inline]
pub fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    debug_assert_eq!(a.len(), b.len());
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
            // SAFETY: AVX2+FMA 検出済み・スライス境界内アクセスのみ
            return unsafe { dot_f32_avx2(a, b) };
        }
    }
    dot_f32_scalar(a, b)
}

#[inline]
pub fn dot_f32_scalar(a: &[f32], b: &[f32]) -> f32 {
    let mut acc0 = 0.0f32;
    let mut acc1 = 0.0f32;
    let mut acc2 = 0.0f32;
    let mut acc3 = 0.0f32;
    let n = a.len();
    let mut i = 0usize;
    while i + 4 <= n {
        acc0 += a[i] * b[i];
        acc1 += a[i + 1] * b[i + 1];
        acc2 += a[i + 2] * b[i + 2];
        acc3 += a[i + 3] * b[i + 3];
        i += 4;
    }
    let mut acc = (acc0 + acc1) + (acc2 + acc3);
    while i < n {
        acc += a[i] * b[i];
        i += 1;
    }
    acc
}

/// `out[j] += (row[j] as f32) * scale`（INT8 埋め込みプーリングのホットループ）。
#[inline]
pub fn add_i8_scaled(out: &mut [f32], row: &[i8], scale: f32) {
    debug_assert_eq!(out.len(), row.len());
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
            // SAFETY: AVX2+FMA 検出済み・スライス境界内アクセスのみ
            unsafe {
                add_i8_scaled_avx2(out, row, scale);
            }
            return;
        }
    }
    for (o, &q) in out.iter_mut().zip(row.iter()) {
        *o += (q as f32) * scale;
    }
}

#[inline]
pub fn linear_relu(w: &[f32], b: &[f32], x: &[f32], out: &mut [f32]) {
    let in_dim = x.len();
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
            for (o, (&bias, row)) in out
                .iter_mut()
                .zip(b.iter().zip(w.chunks_exact(in_dim)))
            {
                let v = unsafe { dot_f32_avx2(row, x) } + bias;
                *o = if v > 0.0 { v } else { 0.0 };
            }
            return;
        }
    }
    for (o, (&bias, row)) in out
        .iter_mut()
        .zip(b.iter().zip(w.chunks_exact(in_dim)))
    {
        let v = dot_f32_scalar(row, x) + bias;
        *o = if v > 0.0 { v } else { 0.0 };
    }
}

#[inline]
pub fn linear_plain(w: &[f32], b: &[f32], x: &[f32], out: &mut [f32]) {
    let in_dim = x.len();
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
            for (o, (&bias, row)) in out
                .iter_mut()
                .zip(b.iter().zip(w.chunks_exact(in_dim)))
            {
                *o = unsafe { dot_f32_avx2(row, x) } + bias;
            }
            return;
        }
    }
    for (o, (&bias, row)) in out
        .iter_mut()
        .zip(b.iter().zip(w.chunks_exact(in_dim)))
    {
        *o = dot_f32_scalar(row, x) + bias;
    }
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[target_feature(enable = "avx2", enable = "fma")]
unsafe fn dot_f32_avx2(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;

    unsafe {
        let n = a.len();
        let ap = a.as_ptr();
        let bp = b.as_ptr();
        let mut sum0 = _mm256_setzero_ps();
        let mut sum1 = _mm256_setzero_ps();
        let mut i = 0usize;

        while i + 16 <= n {
            let a0 = _mm256_loadu_ps(ap.add(i));
            let b0 = _mm256_loadu_ps(bp.add(i));
            let a1 = _mm256_loadu_ps(ap.add(i + 8));
            let b1 = _mm256_loadu_ps(bp.add(i + 8));
            sum0 = _mm256_fmadd_ps(a0, b0, sum0);
            sum1 = _mm256_fmadd_ps(a1, b1, sum1);
            i += 16;
        }
        while i + 8 <= n {
            let a0 = _mm256_loadu_ps(ap.add(i));
            let b0 = _mm256_loadu_ps(bp.add(i));
            sum0 = _mm256_fmadd_ps(a0, b0, sum0);
            i += 8;
        }

        let sum = _mm256_add_ps(sum0, sum1);
        let hi = _mm256_extractf128_ps(sum, 1);
        let lo = _mm256_castps256_ps128(sum);
        let s128 = _mm_add_ps(lo, hi);
        let shuf = _mm_movehdup_ps(s128);
        let sums = _mm_add_ps(s128, shuf);
        let shuf2 = _mm_movehl_ps(shuf, sums);
        let mut acc = _mm_cvtss_f32(_mm_add_ss(sums, shuf2));

        while i < n {
            acc += *ap.add(i) * *bp.add(i);
            i += 1;
        }
        acc
    }
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[target_feature(enable = "avx2", enable = "fma")]
unsafe fn add_i8_scaled_avx2(out: &mut [f32], row: &[i8], scale: f32) {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;

    unsafe {
        let n = out.len();
        let op = out.as_mut_ptr();
        let rp = row.as_ptr();
        let vs = _mm256_set1_ps(scale);
        let mut i = 0usize;

        while i + 8 <= n {
            let q8 = _mm_loadl_epi64(rp.add(i) as *const __m128i);
            let q32 = _mm256_cvtepi8_epi32(q8);
            let qf = _mm256_cvtepi32_ps(q32);
            let cur = _mm256_loadu_ps(op.add(i));
            let nxt = _mm256_fmadd_ps(qf, vs, cur);
            _mm256_storeu_ps(op.add(i), nxt);
            i += 8;
        }
        while i < n {
            *op.add(i) += (*rp.add(i) as f32) * scale;
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avx2_matches_scalar() {
        let a: Vec<f32> = (0..73).map(|i| (i as f32 * 0.13).sin()).collect();
        let b: Vec<f32> = (0..73).map(|i| (i as f32 * 0.29).cos()).collect();
        let d1 = dot_f32(&a, &b);
        let d2 = dot_f32_scalar(&a, &b);
        assert!((d1 - d2).abs() < 1e-4, "d1={d1} d2={d2}");

        let mut out_simd = vec![0.25f32; 64];
        let mut out_ref = vec![0.25f32; 64];
        let row: Vec<i8> = (0..64).map(|i| ((i as i32 * 7) % 200 - 100) as i8).collect();
        add_i8_scaled(&mut out_simd, &row, 0.015);
        for (o, &q) in out_ref.iter_mut().zip(&row) {
            *o += (q as f32) * 0.015;
        }
        for (x, y) in out_simd.iter().zip(&out_ref) {
            assert!((x - y).abs() < 1e-5, "{x} vs {y}");
        }
    }
}
