//! Aimlabs 风格 3D 珠光热力球渲染引擎（`src/gui/aimlabs_heatmap.rs`）。
//!
//! 本模块负责在纯 Rust 中离线生成 `256 × 256` RGBA [`egui::ColorImage`]：
//! - 内部密度场在 `128 × 128` 分辨率上通过 `O(N)` 双线性投放（splatting）+ 两步可分离 1D 高斯模糊生成，
//!   即使遇到包含 6,000 发逐 tick 事件的旧版光束跟靶存档也能在 < 2ms 内完成，彻底消除 UI 卡顿；
//! - 最终着色在 `256 × 256` 上对密度场做双线性采样并结合 3D 半球法线 Blinn-Phong 珠光白球光照，
//!   呈现 Aimlabs 标志性热力色谱（**冰蓝青 → 荧光薄荷绿 → 亮黄 → 高饱和品红/亮粉**）与球外电光蓝脱靶光斑。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{self, Color32};

use crate::gui::data::{
    is_backfill_coordinate_system, is_beam_tick_session, is_continuous_beam_tracking,
};
use crate::gui::tabs::ShotFilter;
use crate::gui::theme::palette;
use crate::types::{AiCoachSessionReport, TrackingHeatmapGrid};

/// 内部连续密度场计算分辨率（128×128，搭配 256×256 球面双线性采样兼顾丝滑与极速）
const FIELD_SIZE: usize = 128;
/// 生成纹理分辨率（正方形边长像素）
pub(crate) const AIMLABS_TEX_SIZE: usize = 256;
/// 纹理覆盖的归一化半径半宽（`u, v ∈ [-2.30R, +2.30R]`，使 `1.0R` 球体直径约占画布 43.5%）
pub(crate) const AIMLABS_EXTENT_R: f32 = 2.30;

/// Aimlabs 热力球当前采样数据源模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AimlabsSourceMode {
    /// 离散点击 / 甩枪事件（`shot_events` O(N) 栅格投放 + 可分离高斯平滑）
    ClickScatter,
    /// 连续跟枪 / 光束 2D 停留密度网格（双线性升采样 + 可分离高斯平滑）
    TrackingGrid,
    /// 旧版跟枪存档无 2D 网格且无事件：由质心与 1σ 标准差解析重建平滑热力云
    LegacySummaryApprox,
    /// 0 发空局或 RawInput 离线回填：仅展示干净的 3D 珠光白球
    Empty,
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = edge1 - edge0;
    if denom.abs() < 1e-6 {
        return 0.0;
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

#[inline]
fn lerp_rgb(c0: [f32; 3], c1: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        c0[0] + (c1[0] - c0[0]) * t,
        c0[1] + (c1[1] - c0[1]) * t,
        c0[2] + (c1[2] - c0[2]) * t,
    ]
}

/// 判断报告是否包含可用于近似重建的旧版汇总统计（非回填且五环或四象限非零）
pub(crate) fn report_has_heatmap_summary(report: &AiCoachSessionReport) -> bool {
    let hm = &report.accuracy_heatmap;
    if is_backfill_coordinate_system(&hm.coordinate_system) {
        return false;
    }
    if hm
        .tracking_density_grid
        .as_ref()
        .map(|g| g.total_samples > 0)
        .unwrap_or(false)
    {
        return true;
    }
    let rz = &hm.radial_zone_pct;
    let rz_sum = rz.bullseye_0_to_0_33
        + rz.inner_ring_0_33_to_0_66
        + rz.outer_edge_0_66_to_1_0
        + rz.near_miss_1_0_to_1_5
        + rz.far_miss_gt_1_5;
    let q = &hm.quadrant_distribution_pct;
    let q_sum = q.top_right + q.top_left + q.bottom_left + q.bottom_right;
    rz_sum > 0.1 || q_sum > 0.1
}

/// 校验并提取合法的 2D 靶面停留密度网格
pub(crate) fn extract_valid_density_grid(
    report: &AiCoachSessionReport,
) -> Option<&TrackingHeatmapGrid> {
    let g = report.accuracy_heatmap.tracking_density_grid.as_ref()?;
    let expected = (g.grid_size as usize).checked_mul(g.grid_size as usize)?;
    if g.grid_size > 0
        && g.extent_r > 0.0
        && g.in_bounds_samples > 0
        && g.cells.len() == expected
    {
        Some(g)
    } else {
        None
    }
}

/// 任意方形场尺寸下的像素中心转归一化坐标 `(u, v)`（`py = 0` 对应顶部 `+AIMLABS_EXTENT_R`）
#[inline]
fn grid_pixel_to_uv(px: usize, py: usize, size: usize) -> (f32, f32) {
    let fx = (px as f32 + 0.5) / size as f32;
    let fy = (py as f32 + 0.5) / size as f32;
    let u = (fx * 2.0 - 1.0) * AIMLABS_EXTENT_R;
    let v = (1.0 - fy * 2.0) * AIMLABS_EXTENT_R;
    (u, v)
}

/// 归一化坐标 `(u, v)` 转指定尺寸缓冲区的连续浮点像素坐标
#[inline]
fn uv_to_grid_pixel(u: f32, v: f32, size: usize) -> (f32, f32) {
    let fx = (u / AIMLABS_EXTENT_R + 1.0) * 0.5;
    let fy = (1.0 - v / AIMLABS_EXTENT_R) * 0.5;
    (fx * size as f32 - 0.5, fy * size as f32 - 0.5)
}

/// 将单发落点按 2×2 双线性权重投放到 `size × size` 密度缓冲区（恒定 `O(1)` 耗时）
#[inline]
fn splat_bilinear(buf: &mut [f32], size: usize, u: f32, v: f32, weight: f32) {
    let (fx, fy) = uv_to_grid_pixel(u, v, size);
    let max_i = size as isize - 1;
    let x0_i = fx.floor() as isize;
    let y0_i = fy.floor() as isize;
    let tx = fx - x0_i as f32;
    let ty = fy - y0_i as f32;

    let pairs = [
        (x0_i, y0_i, (1.0 - tx) * (1.0 - ty)),
        (x0_i + 1, y0_i, tx * (1.0 - ty)),
        (x0_i, y0_i + 1, (1.0 - tx) * ty),
        (x0_i + 1, y0_i + 1, tx * ty),
    ];
    for (xi, yi, w) in pairs {
        if xi >= 0 && xi <= max_i && yi >= 0 && yi <= max_i && w > 0.0 {
            buf[(yi as usize) * size + (xi as usize)] += weight * w;
        }
    }
}

/// 对 `size × size` 浮点场执行两步可分离 1D 高斯模糊，返回模糊后切片与 1D 核中心权重 `k0`。
///
/// 相比逐点嵌套循环计算二维 `exp()`，可分离模糊将复杂度从 `O(N_shots × R²)` 降至 `O(N_shots + W × H × R)`，
/// 单帧仅约 40 万次乘加，6,000 发会话亦可稳定控制在 1–2ms 内完成。
fn separable_gaussian_blur(src: &[f32], size: usize, sigma_px: f32) -> (Vec<f32>, f32) {
    let len = size * size;
    if sigma_px <= 0.15 {
        return (src.to_vec(), 1.0);
    }
    let radius = (sigma_px * 3.0).ceil().clamp(1.0, 28.0) as isize;
    let mut kernel = Vec::with_capacity((radius * 2 + 1) as usize);
    let mut ksum = 0.0_f32;
    let inv_2sig2 = 1.0 / (2.0 * sigma_px * sigma_px);
    for k in -radius..=radius {
        let w = (-((k * k) as f32) * inv_2sig2).exp();
        kernel.push(w);
        ksum += w;
    }
    for w in &mut kernel {
        *w /= ksum;
    }
    let k0 = kernel[radius as usize];

    let mut tmp = vec![0.0_f32; len];
    let max_idx = size as isize - 1;
    // 1. 水平一维卷积
    for py in 0..size {
        let row_off = py * size;
        for px in 0..size {
            let mut acc = 0.0_f32;
            for (ki, &w) in kernel.iter().enumerate() {
                let sx = (px as isize + ki as isize - radius).clamp(0, max_idx) as usize;
                acc += src[row_off + sx] * w;
            }
            tmp[row_off + px] = acc;
        }
    }
    // 2. 垂直一维卷积
    let mut dst = vec![0.0_f32; len];
    for py in 0..size {
        for px in 0..size {
            let mut acc = 0.0_f32;
            for (ki, &w) in kernel.iter().enumerate() {
                let sy = (py as isize + ki as isize - radius).clamp(0, max_idx) as usize;
                acc += tmp[sy * size + px] * w;
            }
            dst[py * size + px] = acc;
        }
    }
    (dst, k0)
}

/// 从 `size × size` 浮点场中双线性采样 `(u, v)` 处的平滑密度值
#[inline]
fn sample_field_bilinear(field: &[f32], size: usize, u: f32, v: f32) -> f32 {
    let (fx, fy) = uv_to_grid_pixel(u, v, size);
    let max_i = size as isize - 1;
    let x0 = (fx.floor() as isize).clamp(0, max_i) as usize;
    let y0 = (fy.floor() as isize).clamp(0, max_i) as usize;
    let x1 = (x0 + 1).min(size - 1);
    let y1 = (y0 + 1).min(size - 1);
    let tx = (fx - fx.floor()).clamp(0.0, 1.0);
    let ty = (fy - fy.floor()).clamp(0.0, 1.0);

    let v00 = field[y0 * size + x0];
    let v10 = field[y0 * size + x1];
    let v01 = field[y1 * size + x0];
    let v11 = field[y1 * size + x1];
    let top = v00 + (v10 - v00) * tx;
    let bot = v01 + (v11 - v01) * tx;
    top + (bot - top) * ty
}

/// Aimlabs 球面霓虹热力色谱映射：`([R, G, B], alpha)`
fn aimlabs_thermal_color(t: f32) -> ([f32; 3], f32) {
    let t = t.clamp(0.0, 1.0);
    if t < 0.08 {
        return ([42.0, 200.0, 255.0], 0.0);
    }
    const CYAN_ICE: [f32; 3] = [42.0, 200.0, 255.0];
    const MINT_GREEN: [f32; 3] = [84.0, 244.0, 150.0];
    const BRIGHT_YELLOW: [f32; 3] = [252.0, 234.0, 82.0];
    const NEON_MAGENTA: [f32; 3] = [255.0, 86.0, 214.0];
    const HOT_PINK: [f32; 3] = [255.0, 134.0, 236.0];

    if t < 0.28 {
        let k = (t - 0.08) / 0.20;
        let alpha = smoothstep(0.08, 0.28, t) * 0.74;
        (lerp_rgb(CYAN_ICE, [48.0, 224.0, 205.0], k), alpha)
    } else if t < 0.52 {
        let k = (t - 0.28) / 0.24;
        let alpha = lerp_f32(0.74, 0.86, k);
        (lerp_rgb(MINT_GREEN, [188.0, 246.0, 102.0], k), alpha)
    } else if t < 0.74 {
        let k = (t - 0.52) / 0.22;
        let alpha = lerp_f32(0.86, 0.92, k);
        (lerp_rgb(BRIGHT_YELLOW, [255.0, 146.0, 174.0], k), alpha)
    } else {
        let k = (t - 0.74) / 0.26;
        let alpha = lerp_f32(0.92, 0.96, k);
        (lerp_rgb(NEON_MAGENTA, HOT_PINK, k), alpha)
    }
}

/// 将 `TrackingHeatmapGrid` 双线性升采样到 `FIELD_SIZE × FIELD_SIZE` 并执行可分离高斯平滑，
/// 彻底消除 `24 × 24` 方格马赛克，还原连续流动的 Aimlabs 热力场。
fn populate_from_density_grid(
    grid: &TrackingHeatmapGrid,
    in_field: &mut [f32],
    out_field: &mut [f32],
) {
    let gs = grid.grid_size as usize;
    let cell_uv = (2.0 * grid.extent_r) / (gs as f32);
    let len = FIELD_SIZE * FIELD_SIZE;
    let mut raw = vec![0.0_f32; len];

    // 1. 双线性插值采样 24×24 网格到 FIELD_SIZE×FIELD_SIZE
    for py in 0..FIELD_SIZE {
        for px in 0..FIELD_SIZE {
            let (u, v) = grid_pixel_to_uv(px, py, FIELD_SIZE);
            if u.abs() > grid.extent_r || v.abs() > grid.extent_r {
                continue;
            }
            let cf = (u + grid.extent_r) / cell_uv - 0.5;
            let rf = (grid.extent_r - v) / cell_uv - 0.5;
            let c0 = (cf.floor() as isize).clamp(0, gs as isize - 1) as usize;
            let r0 = (rf.floor() as isize).clamp(0, gs as isize - 1) as usize;
            let c1 = (c0 + 1).min(gs - 1);
            let r1 = (r0 + 1).min(gs - 1);
            let tx = (cf - cf.floor()).clamp(0.0, 1.0);
            let ty = (rf - rf.floor()).clamp(0.0, 1.0);

            let v00 = grid.cells[r0 * gs + c0] as f32;
            let v10 = grid.cells[r0 * gs + c1] as f32;
            let v01 = grid.cells[r1 * gs + c0] as f32;
            let v11 = grid.cells[r1 * gs + c1] as f32;

            let top = v00 + (v10 - v00) * tx;
            let bot = v01 + (v11 - v01) * tx;
            raw[py * FIELD_SIZE + px] = top + (bot - top) * ty;
        }
    }

    // 2. 两步可分离高斯模糊（sigma = 3.25 @ 128px 等价于 6.5 @ 256px）
    let (blurred, _) = separable_gaussian_blur(&raw, FIELD_SIZE, 3.25);

    // 3. 分别计算球内峰值与全局峰值，并写入 in_field / out_field
    let mut max_in = 0.0_f32;
    let mut max_all = 0.0_f32;
    for py in 0..FIELD_SIZE {
        for px in 0..FIELD_SIZE {
            let (u, v) = grid_pixel_to_uv(px, py, FIELD_SIZE);
            let r = (u * u + v * v).sqrt();
            let val = blurred[py * FIELD_SIZE + px];
            if val > max_all {
                max_all = val;
            }
            if r <= 1.03 && val > max_in {
                max_in = val;
            }
        }
    }

    let denom_in = (max_in * 0.92).max(1e-5);
    let denom_all = max_all.max(1e-5);
    for py in 0..FIELD_SIZE {
        for px in 0..FIELD_SIZE {
            let idx = py * FIELD_SIZE + px;
            let (u, v) = grid_pixel_to_uv(px, py, FIELD_SIZE);
            let r = (u * u + v * v).sqrt();
            let val = blurred[idx];
            if r <= 1.04 {
                in_field[idx] = (val / denom_in).clamp(0.0, 1.0).powf(0.68);
            }
            if r > 0.94 {
                let edge_fade = smoothstep(AIMLABS_EXTENT_R - 0.05, AIMLABS_EXTENT_R - 0.50, r);
                out_field[idx] = (val / denom_all).clamp(0.0, 1.0).powf(0.58) * 0.85 * edge_fade;
            }
        }
    }
}

/// 由离散点击 / 甩枪 / 旧光束事件 `shot_events` 以 `O(N)` 栅格投放 + 可分离高斯模糊构建热力场
fn populate_from_shots(
    report: &AiCoachSessionReport,
    filter: ShotFilter,
    in_field: &mut [f32],
    out_field: &mut [f32],
) -> bool {
    let filtered: Vec<_> = report
        .shot_events
        .iter()
        .filter(|s| filter.matches(s))
        .collect();
    if filtered.is_empty() {
        return false;
    }

    let n_shots = filtered.len();
    let is_dense_beam = is_beam_tick_session(report) || n_shots > 400;
    let sigma_in = if n_shots <= 40 {
        0.24_f32
    } else if n_shots <= 100 {
        0.20_f32
    } else {
        0.17_f32
    };
    let sigma_miss = if is_dense_beam { 0.14_f32 } else { 0.078_f32 };
    let px_per_r = FIELD_SIZE as f32 / (2.0 * AIMLABS_EXTENT_R);

    let len = FIELD_SIZE * FIELD_SIZE;
    let mut in_raw = vec![0.0_f32; len];
    let mut out_raw = vec![0.0_f32; len];

    // O(N) 单趟双线性投放
    for s in &filtered {
        if !s.u_norm.is_finite() || !s.v_norm.is_finite() {
            continue;
        }
        let r_raw = (s.u_norm * s.u_norm + s.v_norm * s.v_norm).sqrt();

        if s.is_hit || r_raw <= 1.35 {
            let weight = if s.is_hit { 1.0 } else { 0.45 };
            splat_bilinear(&mut in_raw, FIELD_SIZE, s.u_norm, s.v_norm, weight);
        }

        if !s.is_hit || r_raw > 1.0 {
            let max_r = AIMLABS_EXTENT_R - 0.16;
            let (um, vm) = if r_raw > max_r && r_raw > 1e-4 {
                let k = max_r / r_raw;
                (s.u_norm * k, s.v_norm * k)
            } else {
                (s.u_norm, s.v_norm)
            };
            splat_bilinear(&mut out_raw, FIELD_SIZE, um, vm, 1.0);
        }
    }

    let (in_blurred, _) = separable_gaussian_blur(&in_raw, FIELD_SIZE, sigma_in * px_per_r);
    let (out_blurred, out_k0) = separable_gaussian_blur(&out_raw, FIELD_SIZE, sigma_miss * px_per_r);

    // 归一化球内密度场（限定在球体半径范围内取峰值）
    let mut max_in = 0.0_f32;
    for py in 0..FIELD_SIZE {
        for px in 0..FIELD_SIZE {
            let (u, v) = grid_pixel_to_uv(px, py, FIELD_SIZE);
            if u * u + v * v <= 1.04 * 1.04 {
                let val = in_blurred[py * FIELD_SIZE + px];
                if val > max_in {
                    max_in = val;
                }
            }
        }
    }
    if max_in > 1e-6 {
        let denom = if is_dense_beam {
            max_in * 0.92
        } else {
            max_in
        };
        let gamma = if is_dense_beam { 0.68 } else { 0.74 };
        for i in 0..len {
            in_field[i] = (in_blurred[i] / denom).clamp(0.0, 1.0).powf(gamma);
        }
    }

    // 球外脱靶场：高密度旧光束局按全局峰值柔化为蓝雾，离散点击局还原单点发光蓝斑
    if is_dense_beam {
        let max_out = out_blurred.iter().copied().fold(0.0_f32, f32::max);
        if max_out > 1e-6 {
            for py in 0..FIELD_SIZE {
                for px in 0..FIELD_SIZE {
                    let idx = py * FIELD_SIZE + px;
                    let (u, v) = grid_pixel_to_uv(px, py, FIELD_SIZE);
                    let r = (u * u + v * v).sqrt();
                    if r > 0.94 {
                        let fade = smoothstep(AIMLABS_EXTENT_R - 0.05, AIMLABS_EXTENT_R - 0.50, r);
                        out_field[idx] =
                            (out_blurred[idx] / max_out).clamp(0.0, 1.0).powf(0.58) * 0.85 * fade;
                    }
                }
            }
        }
    } else {
        // 单点脉冲经可分离二维模糊后中心峰值为 k0^2，用其归一化使每颗脱靶蓝点保持一致亮度
        let peak_unit = (out_k0 * out_k0).max(1e-6);
        for i in 0..len {
            let norm_v = out_blurred[i] / peak_unit;
            out_field[i] = (1.0 - (-norm_v * 1.55).exp()).clamp(0.0, 1.0);
        }
    }

    true
}

/// 兼容旧版跟枪存档（无 `tracking_density_grid` 且无 `shot_events`）：
/// 依据 `hit_centroid`、`miss_centroid` 与 `spread_std` 重建平滑高斯近似热力场
fn populate_from_legacy_summary(
    report: &AiCoachSessionReport,
    in_field: &mut [f32],
    out_field: &mut [f32],
) {
    let hm = &report.accuracy_heatmap;
    let hc = &hm.hit_centroid;
    let mc = &hm.miss_centroid;
    let sig_u = hm.spread_std.u_std.clamp(0.28, 1.40);
    let sig_v = hm.spread_std.v_std.clamp(0.28, 1.40);

    for py in 0..FIELD_SIZE {
        for px in 0..FIELD_SIZE {
            let idx = py * FIELD_SIZE + px;
            let (u, v) = grid_pixel_to_uv(px, py, FIELD_SIZE);
            let r = (u * u + v * v).sqrt();

            let du = (u - hc.u) / sig_u;
            let dv = (v - hc.v) / sig_v;
            let g_in = (-0.5 * (du * du + dv * dv)).exp();
            if r <= 1.04 {
                in_field[idx] = g_in.powf(0.75);
            }

            if r > 0.96 {
                let dmu = (u - mc.u) / (sig_u * 1.15);
                let dmv = (v - mc.v) / (sig_v * 1.15);
                let g_out = (-0.5 * (dmu * dmu + dmv * dmv)).exp();
                let fade = smoothstep(AIMLABS_EXTENT_R - 0.05, AIMLABS_EXTENT_R - 0.55, r);
                out_field[idx] = g_out * 0.65 * fade;
            }
        }
    }
}

/// 将 `FIELD_SIZE × FIELD_SIZE` 球内/球外连续密度场采样并渲染为带 3D 珠光球面光照的 `256 × 256` `ColorImage`
fn shade_aimlabs_sphere_image(in_field: &[f32], out_field: &[f32]) -> egui::ColorImage {
    let mut img = egui::ColorImage::new(
        [AIMLABS_TEX_SIZE, AIMLABS_TEX_SIZE],
        Color32::TRANSPARENT,
    );

    // 主光源方向（左前上方），与参考图 3D 白球左上受光面、右下柔和阴影一致
    let lx = -0.36_f32;
    let ly = 0.44_f32;
    let lz = 0.822_f32; // sqrt(1 - 0.36^2 - 0.44^2) ≈ 0.8227
    let hx = lx;
    let hy = ly;
    let hz = lz + 1.0;
    let h_len = (hx * hx + hy * hy + hz * hz).sqrt();
    let (hx, hy, hz) = (hx / h_len, hy / h_len, hz / h_len);

    let bg_rgb = [
        palette::BG_CANVAS.r() as f32,
        palette::BG_CANVAS.g() as f32,
        palette::BG_CANVAS.b() as f32,
    ];
    let aa = 0.016_f32;

    for py in 0..AIMLABS_TEX_SIZE {
        for px in 0..AIMLABS_TEX_SIZE {
            let idx = py * AIMLABS_TEX_SIZE + px;
            let (u, v) = grid_pixel_to_uv(px, py, AIMLABS_TEX_SIZE);
            let r = (u * u + v * v).sqrt();

            // 1. 画布背景 + 球体外围柔和环境光晕 + 球外电光蓝脱靶光斑
            let halo = if r > 1.0 {
                let dr = (r - 1.0) / 0.24;
                (-dr * dr).exp() * 0.11
            } else {
                0.0
            };
            let mut outer_rgb = lerp_rgb(bg_rgb, [165.0, 195.0, 228.0], halo);
            let out_v = sample_field_bilinear(out_field, FIELD_SIZE, u, v).clamp(0.0, 1.0);
            if out_v > 0.01 {
                let dot_rgb = lerp_rgb([14.0, 130.0, 226.0], [108.0, 224.0, 255.0], out_v);
                outer_rgb = lerp_rgb(outer_rgb, dot_rgb, out_v * 0.94);
            }

            // 2. 3D 珠光白球与霓虹热力层合成（仅在 r <= 1.0 + aa 内）
            let sphere_alpha = smoothstep(1.0 + aa, 1.0 - aa, r);
            let final_rgb = if sphere_alpha > 0.0 {
                let r_clamped = r.min(1.0);
                let z = (1.0 - r_clamped * r_clamped).max(0.0).sqrt();
                let ndotl = (u * lx + v * ly + z * lz).clamp(0.0, 1.0);
                let shade = 0.42 + 0.58 * ndotl.powf(0.80);
                let ndoth = (u * hx + v * hy + z * hz).clamp(0.0, 1.0);
                let spec = ndoth.powf(24.0) * 0.20;
                let rim = (1.0 - z).powf(2.6) * 0.08;

                let mut sphere_rgb = [
                    (236.0 * shade + 255.0 * spec + 180.0 * rim).min(255.0),
                    (241.0 * shade + 255.0 * spec + 200.0 * rim).min(255.0),
                    (248.0 * shade + 255.0 * spec + 225.0 * rim).min(255.0),
                ];

                let in_v = sample_field_bilinear(in_field, FIELD_SIZE, u, v);
                let (heat_rgb, heat_alpha) = aimlabs_thermal_color(in_v);
                if heat_alpha > 0.0 {
                    // 保留 3D 球面的明暗立体感，避免热点压平为 2D 贴图
                    let shaded_heat = [
                        (heat_rgb[0] * (0.72 + 0.28 * shade)).min(255.0),
                        (heat_rgb[1] * (0.72 + 0.28 * shade)).min(255.0),
                        (heat_rgb[2] * (0.72 + 0.28 * shade)).min(255.0),
                    ];
                    sphere_rgb = lerp_rgb(sphere_rgb, shaded_heat, heat_alpha);
                }

                lerp_rgb(outer_rgb, sphere_rgb, sphere_alpha)
            } else {
                outer_rgb
            };

            img.pixels[idx] = Color32::from_rgb(
                final_rgb[0].round().clamp(0.0, 255.0) as u8,
                final_rgb[1].round().clamp(0.0, 255.0) as u8,
                final_rgb[2].round().clamp(0.0, 255.0) as u8,
            );
        }
    }

    img
}

/// 根据会话报告与过滤条件生成 Aimlabs 风格 `256 × 256` 热力球纹理图像
pub(crate) fn build_aimlabs_heatmap_image(
    report: &AiCoachSessionReport,
    filter: ShotFilter,
    prefer_density_overlay: bool,
) -> (egui::ColorImage, AimlabsSourceMode) {
    let len = FIELD_SIZE * FIELD_SIZE;
    let mut in_field = vec![0.0_f32; len];
    let mut out_field = vec![0.0_f32; len];

    if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
        return (
            shade_aimlabs_sphere_image(&in_field, &out_field),
            AimlabsSourceMode::Empty,
        );
    }

    let grid_opt = extract_valid_density_grid(report);
    let has_shots = !report.shot_events.is_empty();
    let use_grid = grid_opt.is_some()
        && (!has_shots || is_continuous_beam_tracking(report) || prefer_density_overlay);

    let mode = if use_grid {
        populate_from_density_grid(grid_opt.unwrap(), &mut in_field, &mut out_field);
        AimlabsSourceMode::TrackingGrid
    } else if has_shots {
        if populate_from_shots(report, filter, &mut in_field, &mut out_field) {
            AimlabsSourceMode::ClickScatter
        } else {
            AimlabsSourceMode::Empty
        }
    } else if report_has_heatmap_summary(report) {
        populate_from_legacy_summary(report, &mut in_field, &mut out_field);
        AimlabsSourceMode::LegacySummaryApprox
    } else {
        AimlabsSourceMode::Empty
    };

    (shade_aimlabs_sphere_image(&in_field, &out_field), mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::heatmap::{
        build_uv_density_grid, DEFAULT_DENSITY_GRID_EXTENT_R, DEFAULT_DENSITY_GRID_SIZE,
    };
    use crate::types::ShotEventRecord;
    use std::time::Instant;

    #[test]
    fn test_aimlabs_heatmap_image_modes() {
        // 1. 离散点击模式：靶心密集命中 + 球外脱靶蓝点
        let mut click_report = AiCoachSessionReport::default();
        click_report.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();
        for i in 0..24 {
            let ang = (i as f32) * 0.25;
            click_report.shot_events.push(ShotEventRecord {
                shot_id: i,
                is_hit: true,
                u_norm: 0.12 * ang.cos(),
                v_norm: 0.12 * ang.sin(),
                r_norm: 0.12,
                ..Default::default()
            });
        }
        click_report.shot_events.push(ShotEventRecord {
            shot_id: 99,
            is_hit: false,
            u_norm: 1.55,
            v_norm: 0.0,
            r_norm: 1.55,
            ..Default::default()
        });

        let (img_click, mode_click) =
            build_aimlabs_heatmap_image(&click_report, ShotFilter::All, false);
        assert_eq!(mode_click, AimlabsSourceMode::ClickScatter);
        assert_eq!(img_click.size, [AIMLABS_TEX_SIZE, AIMLABS_TEX_SIZE]);

        let center_px = img_click.pixels[(AIMLABS_TEX_SIZE / 2) * AIMLABS_TEX_SIZE + AIMLABS_TEX_SIZE / 2];
        let corner_px = img_click.pixels[2 * AIMLABS_TEX_SIZE + 2];
        assert!(
            center_px.r() > 200 && center_px.b() > 160,
            "靶心热点应呈现高亮度品红/粉色，实际 {:?}",
            center_px
        );
        assert!(
            corner_px.r() <= 20 && corner_px.g() <= 24 && corner_px.b() <= 28,
            "角落背景应保持纯暗画布底色，实际 {:?}",
            corner_px
        );

        // 2. 连续跟枪 2D 网格模式
        let mut track_report = AiCoachSessionReport::default();
        track_report.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();
        track_report.tracking_analysis.applicable = true;
        track_report.is_beam_tracking_session = true;
        let samples = std::iter::repeat((0.0_f32, 0.0_f32)).take(200);
        track_report.accuracy_heatmap.tracking_density_grid = build_uv_density_grid(
            samples,
            DEFAULT_DENSITY_GRID_SIZE,
            DEFAULT_DENSITY_GRID_EXTENT_R,
        );
        let (img_track, mode_track) =
            build_aimlabs_heatmap_image(&track_report, ShotFilter::All, false);
        assert_eq!(mode_track, AimlabsSourceMode::TrackingGrid);
        assert_eq!(img_track.size, [AIMLABS_TEX_SIZE, AIMLABS_TEX_SIZE]);

        // 3. 旧版无网格光束汇总近似模式
        let mut legacy_report = AiCoachSessionReport::default();
        legacy_report.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();
        legacy_report.accuracy_heatmap.radial_zone_pct.bullseye_0_to_0_33 = 45.0;
        legacy_report.accuracy_heatmap.spread_std.u_std = 0.55;
        legacy_report.accuracy_heatmap.spread_std.v_std = 0.45;
        let (_, mode_legacy) =
            build_aimlabs_heatmap_image(&legacy_report, ShotFilter::All, false);
        assert_eq!(mode_legacy, AimlabsSourceMode::LegacySummaryApprox);

        // 4. 空报告 / 回填拦截模式
        let empty_report = AiCoachSessionReport::default();
        let (_, mode_empty) =
            build_aimlabs_heatmap_image(&empty_report, ShotFilter::All, false);
        assert_eq!(mode_empty, AimlabsSourceMode::Empty);
    }

    #[test]
    fn test_aimlabs_heatmap_large_beam_session_is_fast() {
        // 模拟 6,000 发逐 tick 事件的旧版光束跟靶存档（曾导致 O(N * R^2) 卡死主线程）
        let mut report = AiCoachSessionReport::default();
        report.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();
        report.tracking_analysis.applicable = true;
        report.shot_events = (0..6000)
            .map(|i| {
                let ang = (i as f32) * 0.13;
                let r = ((i % 18) as f32) * 0.11;
                ShotEventRecord {
                    shot_id: i,
                    is_hit: r <= 1.0,
                    u_norm: r * ang.cos(),
                    v_norm: r * ang.sin(),
                    r_norm: r,
                    ttfm_ms: 3.0,
                    primary_flick_ms: 4.0,
                    micro_corr_ms: 2.0,
                    trigger_delay_ms: 1.0,
                    ..Default::default()
                }
            })
            .collect();

        let t0 = Instant::now();
        let (img, mode) = build_aimlabs_heatmap_image(&report, ShotFilter::All, false);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        eprintln!(
            "6000-shot Aimlabs heatmap render elapsed: {:.2} ms",
            elapsed_ms
        );

        assert_eq!(mode, AimlabsSourceMode::ClickScatter);
        assert_eq!(img.size, [AIMLABS_TEX_SIZE, AIMLABS_TEX_SIZE]);
        assert!(
            elapsed_ms < 500.0,
            "6000 发旧光束热力球渲染耗时过长 ({:.1} ms)",
            elapsed_ms
        );
    }
}
