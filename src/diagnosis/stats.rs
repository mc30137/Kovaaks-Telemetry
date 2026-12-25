//! 诊断引擎专用纯统计原语（零第三方依赖，自动过滤非有限值）。

/// 双比例差异检验结果（百分比口径）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProportionDiff {
    pub p1_pct: f64,
    pub p2_pct: f64,
    /// `p2_pct - p1_pct`
    pub diff_pct: f64,
    /// 带拉普拉斯平滑防 0 方差的未合并标准误（百分点）
    pub se_pct: f64,
    /// `diff_pct / se_pct`
    pub z_score: f64,
}

/// 相对个人历史基线的稳健偏差
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RobustDelta {
    pub median: f64,
    pub iqr: f64,
    pub mad: f64,
    pub delta: f64,
    pub robust_z: f64,
}

/// 过滤非有限值并升序排列
pub fn finite_sorted(values: &[f64]) -> Vec<f64> {
    let mut out: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    out.sort_unstable_by(f64::total_cmp);
    out
}

/// 线性插值分位数（`p` 钳制在 `0..=1`）
pub fn quantile(values: &[f64], p: f64) -> Option<f64> {
    let s = finite_sorted(values);
    if s.is_empty() {
        return None;
    }
    let idx = p.clamp(0.0, 1.0) * (s.len() - 1) as f64;
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    let frac = idx.fract();
    Some(s[lo] + (s[hi] - s[lo]) * frac)
}

#[inline]
pub fn median(values: &[f64]) -> Option<f64> {
    quantile(values, 0.5)
}

pub fn iqr(values: &[f64]) -> Option<f64> {
    let q75 = quantile(values, 0.75)?;
    let q25 = quantile(values, 0.25)?;
    Some((q75 - q25).max(0.0))
}

pub fn mad(values: &[f64]) -> Option<f64> {
    let med = median(values)?;
    let devs: Vec<f64> = values
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .map(|v| (v - med).abs())
        .collect();
    median(&devs)
}

/// 计算 `current` 在历史样本中的百分位排名 `[0, 100]`
pub fn percentile_rank(current: f64, baseline: &[f64]) -> Option<f64> {
    if !current.is_finite() {
        return None;
    }
    let s = finite_sorted(baseline);
    if s.is_empty() {
        return None;
    }
    let mut below = 0usize;
    let mut equal = 0usize;
    for v in &s {
        if *v < current {
            below += 1;
        } else if (*v - current).abs() <= 1e-9 {
            equal += 1;
        }
    }
    Some(100.0 * (below as f64 + 0.5 * equal as f64) / s.len() as f64)
}

/// Wilson 置信区间（百分比 `[0, 100]`）
pub fn wilson_interval_pct(hits: u32, total: u32, z: f64) -> (f64, f64) {
    if total == 0 {
        return (0.0, 0.0);
    }
    let n = total as f64;
    let p = (hits.min(total) as f64 / n).clamp(0.0, 1.0);
    let z2 = z * z;
    let denom = 1.0 + z2 / n;
    let center = p + z2 / (2.0 * n);
    let margin = z * ((p * (1.0 - p) + z2 / (4.0 * n)) / n).sqrt();
    let lo = (((center - margin) / denom) * 100.0).clamp(0.0, 100.0);
    let hi = (((center + margin) / denom) * 100.0).clamp(0.0, 100.0);
    (lo, hi)
}

/// 双比例差异检验（`group2 - group1`）。
///
/// 采用 +0.5/+1 平滑后的未合并标准误，避免小样本在 0% 或 100% 时方差塌缩成 0 产生假阳性。
pub fn two_proportion_test(h1: u32, n1: u32, h2: u32, n2: u32) -> Option<ProportionDiff> {
    if n1 == 0 || n2 == 0 {
        return None;
    }
    let c1 = h1.min(n1) as f64;
    let c2 = h2.min(n2) as f64;
    let d1 = n1 as f64;
    let d2 = n2 as f64;
    let p1 = c1 / d1;
    let p2 = c2 / d2;
    let p1s = (c1 + 0.5) / (d1 + 1.0);
    let p2s = (c2 + 0.5) / (d2 + 1.0);
    let se = ((p1s * (1.0 - p1s)) / d1 + (p2s * (1.0 - p2s)) / d2).sqrt();
    if se <= 0.0 || !se.is_finite() {
        return None;
    }
    let diff = p2 - p1;
    Some(ProportionDiff {
        p1_pct: p1 * 100.0,
        p2_pct: p2 * 100.0,
        diff_pct: diff * 100.0,
        se_pct: se * 100.0,
        z_score: diff / se,
    })
}

/// 计算相对基线中位数的稳健偏差（使用 `1.4826 * MAD`，退化时回落 `IQR / 1.349`）
pub fn robust_deviation(current: f64, baseline: &[f64]) -> Option<RobustDelta> {
    if !current.is_finite() {
        return None;
    }
    let med = median(baseline)?;
    let spread_iqr = iqr(baseline)?;
    let spread_mad = mad(baseline)?;
    let scale = (1.4826 * spread_mad).max(spread_iqr / 1.349);
    let delta = current - med;
    let robust_z = if scale > 1e-6 { delta / scale } else { 0.0 };
    Some(RobustDelta {
        median: med,
        iqr: spread_iqr,
        mad: spread_mad,
        delta,
        robust_z,
    })
}

/// 从 `shot_events` 子切片估算有效射速（发/秒）
pub fn active_fire_rate_from_times(times_ms: &[f64]) -> Option<f64> {
    if times_ms.len() < 2 {
        return None;
    }
    let first = times_ms.iter().copied().fold(f64::INFINITY, f64::min);
    let last = times_ms.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span_sec = (last - first) / 1000.0;
    if !span_sec.is_finite() || span_sec <= 0.5 {
        return None;
    }
    Some((times_ms.len() - 1) as f64 / span_sec)
}
