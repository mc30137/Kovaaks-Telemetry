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
    if s.is_empty() || p.is_nan() {
        return None;
    }
    let idx = p.clamp(0.0, 1.0) * (s.len() - 1) as f64;
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    let frac = idx.fract();
    let span = s[hi] - s[lo];
    Some(if span.is_finite() {
        s[lo] + span * frac
    } else {
        // 两端均有限但异号，直接相减可能溢出。
        s[lo] * (1.0 - frac) + s[hi] * frac
    })
}

#[inline]
pub fn median(values: &[f64]) -> Option<f64> {
    quantile(values, 0.5)
}

pub fn iqr(values: &[f64]) -> Option<f64> {
    let q75 = quantile(values, 0.75)?;
    let q25 = quantile(values, 0.25)?;
    let spread = q75 - q25;
    spread.is_finite().then_some(spread.max(0.0))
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
        if (*v - current).abs() <= 1e-9 {
            equal += 1;
        } else if *v < current {
            below += 1;
        }
    }
    Some(100.0 * (below as f64 + 0.5 * equal as f64) / s.len() as f64)
}

#[test]
fn percentile_rank_counts_near_ties_symmetrically() {
    assert_eq!(percentile_rank(0.0, &[-5e-10, 5e-10]), Some(50.0));
}

/// Wilson 置信区间（百分比 `[0, 100]`）
pub fn wilson_interval_pct(hits: u32, total: u32, z: f64) -> (f64, f64) {
    if total == 0 {
        return (0.0, 0.0);
    }
    if !(z * z).is_finite() {
        return (0.0, 100.0);
    }
    let z = z.abs();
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
    (scale.is_finite() && delta.is_finite() && robust_z.is_finite()).then_some(RobustDelta {
        median: med,
        iqr: spread_iqr,
        mad: spread_mad,
        delta,
        robust_z,
    })
}

/// 从 `shot_events` 子切片估算有效射速（发/秒）
pub fn active_fire_rate_from_times(times_ms: &[f64]) -> Option<f64> {
    let mut first = f64::INFINITY;
    let mut last = f64::NEG_INFINITY;
    let mut n = 0usize;
    for t in times_ms.iter().copied().filter(|t| t.is_finite()) {
        first = first.min(t);
        last = last.max(t);
        n += 1;
    }
    let span_sec = (last - first) / 1000.0;
    if !span_sec.is_finite() || span_sec <= 0.5 {
        return None;
    }
    Some((n - 1) as f64 / span_sec)
}

/// 从按时间排序的开火时刻计算相邻开火间隔（ISI）中位数（毫秒），避免受局末空窗影响
pub fn median_inter_shot_interval_ms(times_ms: &[f64]) -> Option<f64> {
    if times_ms.len() < 3 {
        return None;
    }
    let mut diffs = Vec::with_capacity(times_ms.len() - 1);
    for w in times_ms.windows(2) {
        let d = w[1] - w[0];
        if d.is_finite() && d > 0.0 && d < 10_000.0 {
            diffs.push(d);
        }
    }
    median(&diffs)
}

/// 标准正态分布上尾分位数近似（Peter Acklam 算法，误差 < 1.2e-9，用于 Bonferroni 多重比较校正）
pub fn normal_quantile_upper(alpha: f64) -> f64 {
    let p = (1.0 - alpha).clamp(1e-12, 1.0 - 1e-12);
    const A: [f64; 6] = [
        -3.969683028665376e+01,
        2.209460984245205e+02,
        -2.759285104469687e+02,
        1.383_577_518_672_69e2,
        -3.066479806614716e+01,
        2.506628277459239e+00,
    ];
    const B: [f64; 5] = [
        -5.447609879822406e+01,
        1.615858368580409e+02,
        -1.556989798598866e+02,
        6.680131188771972e+01,
        -1.328068155288572e+01,
    ];
    const C: [f64; 6] = [
        -7.784894002430293e-03,
        -3.223964580411365e-01,
        -2.400758277161838e+00,
        -2.549732539343734e+00,
        4.374664141464968e+00,
        2.938163982698783e+00,
    ];
    const D: [f64; 4] = [
        7.784695709041462e-03,
        3.224671290700398e-01,
        2.445134137142996e+00,
        3.754408661907416e+00,
    ];
    const P_LOW: f64 = 0.02425;
    const P_HIGH: f64 = 1.0 - P_LOW;

    if p < P_LOW {
        let q = (-2.0 * p.ln()).sqrt();
        (((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    } else if p <= P_HIGH {
        let q = p - 0.5;
        let r = q * q;
        (((((A[0] * r + A[1]) * r + A[2]) * r + A[3]) * r + A[4]) * r + A[5]) * q
            / (((((B[0] * r + B[1]) * r + B[2]) * r + B[3]) * r + B[4]) * r + 1.0)
    } else {
        let q = (-2.0 * (1.0 - p).ln()).sqrt();
        -(((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    }
}

/// 单侧 Bonferroni 校正后的 Z 临界值
pub fn bonferroni_z_one_sided(tests: usize, family_alpha: f64) -> f64 {
    let k = tests.max(1) as f64;
    normal_quantile_upper((family_alpha / k).clamp(1e-9, 0.25))
}

/// 局部时间窗命中数相对于其余时段平均命中速率的泊松标准化 Z 值
pub fn poisson_window_rate_z(
    win_hits: u32,
    win_sec: f64,
    total_hits: u32,
    total_sec: f64,
) -> Option<f64> {
    if !win_sec.is_finite() || !total_sec.is_finite() || win_hits > total_hits
        || win_sec <= 0.5 || total_sec <= win_sec + 1.0 || total_hits == 0
    {
        return None;
    }
    let rest_sec = total_sec - win_sec;
    let rest_hits = total_hits.saturating_sub(win_hits) as f64;
    let rate_rest = (rest_hits / rest_sec).max(1e-4);
    let expected = rate_rest * win_sec;
    let var = expected + (win_sec / rest_sec).powi(2) * rest_hits.max(1.0);
    if var <= 0.0 || !var.is_finite() {
        return None;
    }
    Some((win_hits as f64 - expected) / var.sqrt())
}
