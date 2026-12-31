//! Aimlabs 风格 3D 珠光多形态靶标（球体 / 胶囊柱体 / 倒角方块）热力渲染引擎（`src/gui/aimlabs_heatmap.rs`）。
//!
//! 本模块负责在纯 Rust 中离线生成 `256 × 256` RGBA [`egui::ColorImage`]：
//! - 内部密度场在 `128 × 128` 分辨率上通过 `O(N)` 双线性投放（splatting）+ 两步可分离 1D 高斯模糊生成，
//!   即使遇到包含 6,000 发逐 tick 事件的旧版光束跟靶存档也能在 < 2ms 内完成，彻底消除 UI 卡顿；
//! - 支持三种 3D 靶标几何形态（`SPHERE=0` 珠光白球、`CAPSULE=1` 珠光胶囊柱、`BOX=2` 3D 倒角方块瓷砖），
//!   在 `BOX` 模式下完整保留正方形四角 (`|u|<=1, |v|<=1`) 的命中热力场并渲染 3D 倒角高光棱线。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{self, Color32};

use crate::gui::data::{
    is_backfill_coordinate_system, is_beam_tick_session, is_continuous_beam_tracking,
    resolve_report_collider_kind, resolve_report_target_aspect,
};
use crate::gui::tabs::ShotFilter;
use crate::gui::theme::palette;
use crate::types::{replay_collider_kind, AiCoachSessionReport, TrackingHeatmapGrid};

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

/// 根据碰撞体几何形态计算归一化边界距离 `r_shape`（靶面真实外边界恒对应 `r_shape == 1.0`）：
/// - `SPHERE (0)`：单位圆 `sqrt(u² + v²)`；
/// - `BOX (2)`：`L∞` 切比雪夫正方形 `max(|u|, |v|)`，完整保留四角命中（与 `projection_3d` 命中口径一致）；
/// - `CAPSULE (1)`：竖直圆角胶囊体（柱身比例 `alpha` 与球帽比例 `beta` 由实际半径/半高推导）。
#[inline]
pub(crate) fn shape_normalized_r(u: f32, v: f32, radius_cm: f32, half_height_cm: f32, collider_kind: u8) -> f32 {
    if !u.is_finite() || !v.is_finite() || u.abs().max(v.abs()) > 1.0e17 {
        return f32::MAX;
    }
    let au = u.abs();
    let av = v.abs();
    match collider_kind {
        replay_collider_kind::BOX => au.max(av),
        replay_collider_kind::CAPSULE => {
            let r = radius_cm.max(0.5);
            let h = half_height_cm.max(r);
            if (h - r).abs() <= 0.5 {
                return (au * au + av * av).sqrt();
            }
            let beta = (r / h).clamp(0.05, 1.0);
            let alpha = 1.0 - beta;
            if au <= 1.0 {
                let cap_limit = alpha + beta * (1.0 - au * au).max(0.0).sqrt();
                au.max(av / cap_limit.max(1e-5))
            } else {
                let dv_cap = (av - alpha).max(0.0) / beta;
                (au * au + dv_cap * dv_cap).sqrt()
            }
        }
        _ => (au * au + av * av).sqrt(),
    }
}

/// 计算 3D 靶体表面在归一化坐标 `(u, v)` 处的单位法线 `(nx, ny, nz)`（Blinn-Phong 珠光着色）。
///
/// `target_aspect` 为胶囊的 `H/R`：圆柱躯干占归一化半高的 `alpha = 1 - 1/aspect`，
/// 球帽占 `beta = 1/aspect`。这样 Air Pure 的 R85/H100（aspect≈1.18）会渲染成
/// 近球形短胶囊，而不是与几何无关的固定 alpha=0.42 长柱。
#[inline]
fn surface_normal_3d(
    u: f32,
    v: f32,
    collider_kind: u8,
    target_aspect: f32,
) -> (f32, f32, f32) {
    match collider_kind {
        replay_collider_kind::BOX => {
            // 3D 倒角方块瓷砖：中心平坦微凸区 + 外圈 0.78..1.0 的倒角斜面。
            let bevel_start = 0.78_f32;
            let bevel_width = 0.22_f32;
            let bx = ((u.abs() - bevel_start) / bevel_width).clamp(0.0, 1.0);
            let by = ((v.abs() - bevel_start) / bevel_width).clamp(0.0, 1.0);
            let nx = u.signum() * (0.16 * u.abs().min(bevel_start) + 0.68 * bx * bx);
            let ny = v.signum() * (0.16 * v.abs().min(bevel_start) + 0.68 * by * by);
            let nz = (1.0 - (nx * nx + ny * ny).min(0.96)).max(0.04).sqrt();
            (nx, ny, nz)
        }
        replay_collider_kind::CAPSULE => {
            // 3D 竖直胶囊柱面：水平方向圆柱法线，上下两端平滑过渡到半球帽法线。
            let beta = (1.0 / target_aspect.max(1.0)).clamp(0.05, 1.0);
            let alpha = 1.0 - beta;
            let nx = u.clamp(-1.0, 1.0);
            let ny = if v.abs() <= alpha {
                v * 0.15
            } else {
                v.signum() * ((v.abs() - alpha) / beta).clamp(0.0, 1.0) * 0.88
            };
            let r2 = (nx * nx + ny * ny).min(0.98);
            let nz = (1.0 - r2).max(0.02).sqrt();
            (nx, ny, nz)
        }
        _ => {
            let r_clamped = (u * u + v * v).sqrt().min(1.0);
            let nz = (1.0 - r_clamped * r_clamped).max(0.0).sqrt();
            (u, v, nz)
        }
    }
}

/// 判断报告是否包含可用于近似重建的旧版汇总统计（非回填且五环或四象限非零）
pub(crate) fn report_has_heatmap_summary(report: &AiCoachSessionReport) -> bool {
    let hm = &report.accuracy_heatmap;
    if is_backfill_coordinate_system(&hm.coordinate_system) {
        return false;
    }
    if extract_valid_density_grid(report).is_some() {
        return true;
    }
    if ![hm.hit_centroid.u, hm.hit_centroid.v, hm.miss_centroid.u, hm.miss_centroid.v,
        hm.spread_std.u_std, hm.spread_std.v_std].into_iter().all(f32::is_finite)
    {
        return false;
    }
    let rz = &hm.radial_zone_pct;
    let rz_sum = rz.bullseye_0_to_0_33
        + rz.inner_ring_0_33_to_0_66
        + rz.outer_edge_0_66_to_1_0
        + rz.near_miss_1_0_to_1_5
        + rz.far_miss_gt_1_5;
    let q = &hm.quadrant_distribution_pct;
    let q_sum = q.top_right + q.top_left + q.bottom_left + q.bottom_right;
    (rz_sum.is_finite() && rz_sum > 0.1) || (q_sum.is_finite() && q_sum > 0.1)
}

/// 校验并提取合法的 2D 靶面停留密度网格
pub(crate) fn extract_valid_density_grid(
    report: &AiCoachSessionReport,
) -> Option<&TrackingHeatmapGrid> {
    let g = report.accuracy_heatmap.tracking_density_grid.as_ref()?;
    valid_density_grid(g).then_some(g)
}

fn valid_density_grid(grid: &TrackingHeatmapGrid) -> bool {
    // The recorder uses 24×24. Limit percentile scratch space even when
    // an imported report supplies a matching but enormous cell array.
    let size = usize::from(grid.grid_size);
    (1..=1024).contains(&size)
        && grid.cells.len() == size * size
        && grid.in_bounds_samples > 0
        && grid.in_bounds_samples <= grid.total_samples
        && grid.extent_r > 0.0
        && (2.0 * grid.extent_r / size as f32).is_normal()
        && grid.cells.iter().any(|&count| count > 0)
}

#[inline]
fn valid_field(len: usize, size: usize) -> bool {
    (1..=AIMLABS_TEX_SIZE).contains(&size) && len == size * size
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
    if !valid_field(buf.len(), size) || !weight.is_finite() || weight <= 0.0 {
        return;
    }
    let (fx, fy) = uv_to_grid_pixel(u, v, size);
    // Reject outside the bilinear footprint before casting or adding 1.
    let range = -1.0..size as f32;
    if !range.contains(&fx) || !range.contains(&fy) {
        return;
    }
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
    if !valid_field(src.len(), size) {
        return (Vec::new(), 1.0);
    }
    let len = size * size;
    if !sigma_px.is_finite() || sigma_px <= 0.15 {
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
    if !valid_field(field.len(), size) {
        return 0.0;
    }
    let (fx, fy) = uv_to_grid_pixel(u, v, size);
    if !fx.is_finite() || !fy.is_finite() {
        return 0.0;
    }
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
    collider_kind: u8,
    radius_cm: f32,
    half_height_cm: f32,
    in_field: &mut [f32],
    out_field: &mut [f32],
) {
    if !valid_density_grid(grid) || !valid_field(in_field.len(), FIELD_SIZE)
        || !valid_field(out_field.len(), FIELD_SIZE)
    {
        return;
    }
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

    // 3. 稳健归一化：不能直接用 128×128 场的绝对峰值。
    // Air Pure 这种长局里单个 24×24 单元格可能占到全部样本的 39.5%（10237/25889），
    // 用 max_in 归一化会把其余靶内样本压成接近透明。改用 24×24 原始网格的
    // 「靶内非零 cell P98」作靶内分母，靶外独立取 P95 并乘脱靶率，避免热点吃掉全部动态范围。
    let mut in_cells: Vec<f32> = Vec::new();
    let mut out_cells: Vec<f32> = Vec::new();
    let mut max_in = 0.0_f32;
    let mut max_all = 0.0_f32;
    for py in 0..FIELD_SIZE {
        for px in 0..FIELD_SIZE {
            let (u, v) = grid_pixel_to_uv(px, py, FIELD_SIZE);
            let r_shape = shape_normalized_r(u, v, radius_cm, half_height_cm, collider_kind);
            let val = blurred[py * FIELD_SIZE + px];
            if val > max_all {
                max_all = val;
            }
            if r_shape <= 1.03 && val > max_in {
                max_in = val;
            }
        }
    }
    for r in 0..gs {
        for c in 0..gs {
            let count = grid.cells[r * gs + c] as f32;
            if count <= 0.0 {
                continue;
            }
            let u = (c as f32 + 0.5) / gs as f32 * 2.0 * grid.extent_r - grid.extent_r;
            let v = grid.extent_r - (r as f32 + 0.5) / gs as f32 * 2.0 * grid.extent_r;
            let r_shape = shape_normalized_r(u, v, radius_cm, half_height_cm, collider_kind);
            if r_shape <= 1.03 {
                in_cells.push(count);
            } else if r_shape > 0.94 {
                out_cells.push(count);
            }
        }
    }
    let percentile = |values: &mut [f32], q: f32| -> f32 {
        if values.is_empty() {
            return 0.0;
        }
        values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let idx = (((values.len() - 1) as f32) * q.clamp(0.0, 1.0)).round() as usize;
        values[idx]
    };
    let p98_in = percentile(&mut in_cells, 0.98);
    let p95_out = percentile(&mut out_cells, 0.95);
    let miss_share = if grid.total_samples > 0 {
        ((grid.total_samples.saturating_sub(grid.in_bounds_samples)) as f32
            / grid.total_samples as f32)
            .clamp(0.25, 1.0)
    } else {
        1.0
    };
    // 少量样本或 P98 为 0 时用模糊场峰值的 2% 兜底，避免除零。
    let denom_in = p98_in.max(max_in * 0.02).max(1.0);
    let denom_out = if p95_out > 0.0 {
        (p95_out * miss_share).max(1.0)
    } else {
        (max_all * 0.90).max(1.0)
    };

    for py in 0..FIELD_SIZE {
        for px in 0..FIELD_SIZE {
            let idx = py * FIELD_SIZE + px;
            let (u, v) = grid_pixel_to_uv(px, py, FIELD_SIZE);
            let r_shape = shape_normalized_r(u, v, radius_cm, half_height_cm, collider_kind);
            let r_euclid = (u * u + v * v).sqrt();
            let val = blurred[idx];
            if r_shape <= 1.04 {
                in_field[idx] = (val / denom_in).clamp(0.0, 1.0).powf(0.68);
            }
            if r_shape > 0.94 {
                let edge_fade =
                    smoothstep(AIMLABS_EXTENT_R - 0.05, AIMLABS_EXTENT_R - 0.50, r_euclid);
                out_field[idx] = (val / denom_out).clamp(0.0, 1.0).powf(0.58) * 0.85 * edge_fade;
            }
        }
    }
}

/// 由离散点击 / 甩枪 / 旧光束事件 `shot_events` 以 `O(N)` 栅格投放 + 可分离高斯模糊构建热力场
fn populate_from_shots(
    report: &AiCoachSessionReport,
    filter: ShotFilter,
    collider_kind: u8,
    radius_cm: f32,
    half_height_cm: f32,
    in_field: &mut [f32],
    out_field: &mut [f32],
) -> bool {
    let filtered = report.shot_events.iter()
        .filter(|s| s.u_norm.is_finite() && s.v_norm.is_finite() && filter.matches(s));
    let n_shots = filtered.clone().count();
    if n_shots == 0 {
        return false;
    }
    let is_dense_beam = n_shots > 400 || is_beam_tick_session(report);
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
    for s in filtered {
        let r_shape =
            shape_normalized_r(s.u_norm, s.v_norm, radius_cm, half_height_cm, collider_kind);
        let r_euclid = (s.u_norm * s.u_norm + s.v_norm * s.v_norm).sqrt();

        if s.is_hit || r_shape <= 1.35 {
            let weight = if s.is_hit { 1.0 } else { 0.45 };
            splat_bilinear(&mut in_raw, FIELD_SIZE, s.u_norm, s.v_norm, weight);
        }

        if !s.is_hit || r_shape > 1.0 {
            let max_r = AIMLABS_EXTENT_R - 0.16;
            let (um, vm) = if !r_euclid.is_finite() {
                // A finite extreme miss must keep its direction at the rim.
                let (x, y) = (f64::from(s.u_norm), f64::from(s.v_norm));
                let k = f64::from(max_r) / x.hypot(y);
                ((x * k) as f32, (y * k) as f32)
            } else if r_euclid > max_r && r_euclid > 1e-4 {
                let k = max_r / r_euclid;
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
            if shape_normalized_r(u, v, radius_cm, half_height_cm, collider_kind) <= 1.04 {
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
                    let r_shape =
                        shape_normalized_r(u, v, radius_cm, half_height_cm, collider_kind);
                    let r_euclid = (u * u + v * v).sqrt();
                    if r_shape > 0.94 {
                        let fade = smoothstep(AIMLABS_EXTENT_R - 0.05, AIMLABS_EXTENT_R - 0.50, r_euclid);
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
    collider_kind: u8,
    radius_cm: f32,
    half_height_cm: f32,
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
            let r_shape = shape_normalized_r(u, v, radius_cm, half_height_cm, collider_kind);
            let r_euclid = (u * u + v * v).sqrt();

            let du = (u - hc.u) / sig_u;
            let dv = (v - hc.v) / sig_v;
            let g_in = (-0.5 * (du * du + dv * dv)).exp();
            if r_shape <= 1.04 {
                in_field[idx] = g_in.powf(0.75);
            }

            if r_shape > 0.96 {
                let dmu = (u - mc.u) / (sig_u * 1.15);
                let dmv = (v - mc.v) / (sig_v * 1.15);
                let g_out = (-0.5 * (dmu * dmu + dmv * dmv)).exp();
                let fade = smoothstep(AIMLABS_EXTENT_R - 0.05, AIMLABS_EXTENT_R - 0.55, r_euclid);
                out_field[idx] = g_out * 0.65 * fade;
            }
        }
    }
}

/// 将 `FIELD_SIZE × FIELD_SIZE` 靶内/靶外连续密度场采样并渲染为带 3D 珠光多几何体光照的 `256 × 256` `ColorImage`
fn shade_aimlabs_target_image(
    in_field: &[f32],
    out_field: &[f32],
    collider_kind: u8,
    radius_cm: f32,
    half_height_cm: f32,
) -> egui::ColorImage {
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
            let r_shape = shape_normalized_r(u, v, radius_cm, half_height_cm, collider_kind);

            // 1. 画布背景 + 靶体外围柔和环境光晕 + 靶外电光蓝脱靶光斑
            let halo = if r_shape > 1.0 {
                let dr = (r_shape - 1.0) / 0.24;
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

            // 2. 3D 珠光几何体（Sphere / Capsule / Beveled Box）与霓虹热力层合成
            let target_alpha = smoothstep(1.0 + aa, 1.0 - aa, r_shape);
            let final_rgb = if target_alpha > 0.0 {
                let target_aspect = (half_height_cm / radius_cm.max(0.5)).max(1.0);
                let (nx, ny, nz) = surface_normal_3d(u, v, collider_kind, target_aspect);
                let ndotl = (nx * lx + ny * ly + nz * lz).clamp(0.0, 1.0);
                let shade = 0.42 + 0.58 * ndotl.powf(0.80);
                let ndoth = (nx * hx + ny * hy + nz * hz).clamp(0.0, 1.0);
                let spec = ndoth.powf(24.0) * 0.22;
                let rim = (1.0 - nz).powf(2.4) * 0.09;

                let mut body_rgb = [
                    (236.0 * shade + 255.0 * spec + 180.0 * rim).min(255.0),
                    (241.0 * shade + 255.0 * spec + 200.0 * rim).min(255.0),
                    (248.0 * shade + 255.0 * spec + 225.0 * rim).min(255.0),
                ];

                let in_v = sample_field_bilinear(in_field, FIELD_SIZE, u, v);
                let (heat_rgb, heat_alpha) = aimlabs_thermal_color(in_v);
                if heat_alpha > 0.0 {
                    let shaded_heat = [
                        (heat_rgb[0] * (0.72 + 0.28 * shade)).min(255.0),
                        (heat_rgb[1] * (0.72 + 0.28 * shade)).min(255.0),
                        (heat_rgb[2] * (0.72 + 0.28 * shade)).min(255.0),
                    ];
                    body_rgb = lerp_rgb(body_rgb, shaded_heat, heat_alpha);
                }

                lerp_rgb(outer_rgb, body_rgb, target_alpha)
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
    let collider_kind = resolve_report_collider_kind(report);
    // 旧 Air Pure（R85/H15 被写成 0.176）在这里按 1+H/R 自愈为 1.176，
    // 不再把薄饼靶强制当球。
    let aspect = resolve_report_target_aspect(report);
    let aspect = if aspect.is_finite() { aspect.clamp(0.2, 5.0) } else { 1.0 };
    let (radius_cm, half_height_cm) = (1.0_f32, aspect);

    if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
        return (
            shade_aimlabs_target_image(
                &in_field,
                &out_field,
                collider_kind,
                radius_cm,
                half_height_cm,
            ),
            AimlabsSourceMode::Empty,
        );
    }

    let grid_opt = extract_valid_density_grid(report);
    let has_shots = report.shot_events.iter().any(|s| s.u_norm.is_finite() && s.v_norm.is_finite());
    let use_grid = grid_opt.is_some()
        && (!has_shots || is_continuous_beam_tracking(report) || prefer_density_overlay);

    let mode = if use_grid {
        populate_from_density_grid(
            grid_opt.unwrap(),
            collider_kind,
            radius_cm,
            half_height_cm,
            &mut in_field,
            &mut out_field,
        );
        AimlabsSourceMode::TrackingGrid
    } else if has_shots {
        if populate_from_shots(
            report,
            filter,
            collider_kind,
            radius_cm,
            half_height_cm,
            &mut in_field,
            &mut out_field,
        ) {
            AimlabsSourceMode::ClickScatter
        } else {
            AimlabsSourceMode::Empty
        }
    } else if report_has_heatmap_summary(report) {
        populate_from_legacy_summary(
            report,
            collider_kind,
            radius_cm,
            half_height_cm,
            &mut in_field,
            &mut out_field,
        );
        AimlabsSourceMode::LegacySummaryApprox
    } else {
        AimlabsSourceMode::Empty
    };

    (
        shade_aimlabs_target_image(
            &in_field,
            &out_field,
            collider_kind,
            radius_cm,
            half_height_cm,
        ),
        mode,
    )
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
    fn w7_empty_invalid_single_and_identical_shots() {
        let mut report = AiCoachSessionReport {
            beam_mode_resolved: true,
            ..Default::default()
        };
        let render = |r: &AiCoachSessionReport| build_aimlabs_heatmap_image(r, ShotFilter::All, false);
        let (empty, mode) = render(&report);
        assert_eq!(mode, AimlabsSourceMode::Empty);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            report.shot_events.push(ShotEventRecord {
                u_norm: bad, is_hit: true, ..Default::default()
            });
        }
        let (invalid, mode) = render(&report);
        assert_eq!(mode, AimlabsSourceMode::Empty);
        assert_eq!(empty.pixels, invalid.pixels);
        let hit = ShotEventRecord { is_hit: true, ..Default::default() };
        report.shot_events.push(hit.clone());
        let (mixed, mode) = render(&report);
        assert_eq!(mode, AimlabsSourceMode::ClickScatter);
        report.shot_events = vec![hit.clone()];
        let (single, _) = render(&report);
        assert_eq!(mixed.pixels, single.pixels);
        assert_ne!(single.pixels, empty.pixels);
        report.shot_events = vec![hit; 64];
        let (identical, _) = render(&report);
        assert_ne!(identical.pixels, empty.pixels);
        report.shot_events.truncate(1);
        report.shot_events[0].u_norm = f32::MAX;
        report.shot_events[0].v_norm = -f32::MAX;
        let (huge, _) = render(&report);
        report.shot_events[0].u_norm = 10.;
        report.shot_events[0].v_norm = -10.;
        let (rim, _) = render(&report);
        assert_eq!(huge.pixels, rim.pixels);
        assert_ne!(huge.pixels, empty.pixels);
    }

    #[test]
    fn w7_fixed_seed_splat_fuzz_preserves_finite_mass() {
        let mut state = 0x8354_392bu32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f32::from_bits(state)
        };
        for size in [1, 2, 24, FIELD_SIZE] {
            let mut field = vec![0.0; size * size];
            for _ in 0..2048 {
                let (u, v) = (next(), next());
                splat_bilinear(&mut field, size, u, v, 1.);
                assert!(sample_field_bilinear(&field, size, u, v).is_finite());
            }
            assert!(field.iter().all(|x| x.is_finite() && *x >= 0.));
            let mass = field.iter().sum::<f32>();
            assert!(mass > 0. && mass <= 2048.01);
        }
    }

    #[test]
    fn w7_grid_dimensions_and_zero_density() {
        let mut report = AiCoachSessionReport::default();
        for (size, extent, cells) in [
            (0, 1., vec![]), (1, 0., vec![1]), (1, f32::INFINITY, vec![1]),
            (1, f32::NAN, vec![1]), (1, f32::MAX, vec![1]), (2, 2., vec![1]),
            (1, 2., vec![0]), (u16::MAX, 1., vec![]), (1025, 1., vec![1; 1025 * 1025]),
        ] {
            report.accuracy_heatmap.tracking_density_grid = Some(TrackingHeatmapGrid {
                grid_size: size, extent_r: extent, cells, total_samples: 1, in_bounds_samples: 1,
            });
            assert!(extract_valid_density_grid(&report).is_none());
            assert!(!report_has_heatmap_summary(&report));
        }
        report.accuracy_heatmap.tracking_density_grid = Some(TrackingHeatmapGrid {
            grid_size: 1, extent_r: 2.5, cells: vec![u32::MAX],
            total_samples: u32::MAX, in_bounds_samples: u32::MAX,
        });
        let mut inside = vec![0.; FIELD_SIZE * FIELD_SIZE];
        let mut outside = inside.clone();
        populate_from_density_grid(extract_valid_density_grid(&report).unwrap(), 0, 1., 1.,
            &mut inside, &mut outside);
        assert!(inside.iter().any(|&v| v > 0.9));
        assert!(inside.iter().chain(&outside).all(|v| (0.0..=1.0).contains(v)));
        for n in [0, 2, usize::MAX] {
            let mut buf = [0.0];
            splat_bilinear(&mut buf, n, 0., 0., 1.);
            assert_eq!(buf, [0.0]);
            assert_eq!(sample_field_bilinear(&buf, n, 0., 0.), 0.);
            assert!(separable_gaussian_blur(&buf, n, 1.).0.is_empty());
        }
    }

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
        let samples = std::iter::repeat_n((0.0_f32, 0.0_f32), 200);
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
    fn test_aimlabs_heatmap_box_and_capsule_modes() {
        #[inline]
        fn pixel_for(u: f32, v: f32) -> usize {
            let fx = (u / AIMLABS_EXTENT_R + 1.0) * 0.5;
            let fy = (1.0 - v / AIMLABS_EXTENT_R) * 0.5;
            let px = ((fx * AIMLABS_TEX_SIZE as f32) as usize).min(AIMLABS_TEX_SIZE - 1);
            let py = ((fy * AIMLABS_TEX_SIZE as f32) as usize).min(AIMLABS_TEX_SIZE - 1);
            py * AIMLABS_TEX_SIZE + px
        }

        // 1. 方块靶：四角 (0.85, 0.85) 必须保留珠光靶体像素，而不是被圆形边界裁掉。
        let mut box_report = AiCoachSessionReport::default();
        box_report.accuracy_heatmap.primary_collider_kind = replay_collider_kind::BOX;
        box_report.accuracy_heatmap.primary_target_aspect = 1.0;
        let (img_box, _) = build_aimlabs_heatmap_image(&box_report, ShotFilter::All, false);
        let corner = img_box.pixels[pixel_for(0.85, 0.85)];
        let bg = img_box.pixels[pixel_for(2.2, 2.2)];
        assert!(
            corner.r() > 120 && corner.g() > 120 && corner.b() > 120,
            "方块四角应保留明亮靶体，实际 {:?}",
            corner
        );
        assert!(
            bg.r() <= 24 && bg.g() <= 26 && bg.b() <= 30,
            "靶外远角应保持暗背景，实际 {:?}",
            bg
        );

        // 2. 胶囊靶：长轴顶部 (0, 0.9) 在靶内，侧向超出 (1.3, 0) 在靶外。
        let mut capsule_report = AiCoachSessionReport::default();
        capsule_report.accuracy_heatmap.primary_collider_kind = replay_collider_kind::CAPSULE;
        capsule_report.accuracy_heatmap.primary_target_aspect = 3.0;
        let (img_cap, _) = build_aimlabs_heatmap_image(&capsule_report, ShotFilter::All, false);
        let cap_top = img_cap.pixels[pixel_for(0.0, 0.9)];
        let side_out = img_cap.pixels[pixel_for(1.3, 0.0)];
        assert!(
            cap_top.r() > 120 && cap_top.g() > 120 && cap_top.b() > 120,
            "胶囊顶部球帽应为明亮靶体，实际 {:?}",
            cap_top
        );
        assert!(
            side_out.r() <= 30 && side_out.g() <= 34 && side_out.b() <= 40,
            "胶囊侧向外沿应为暗背景，实际 {:?}",
            side_out
        );

        // 3. 形状范数边界必须与投影层一致（Box 用 L∞，Capsule 侧壁/顶点为 1.0）。
        assert!((shape_normalized_r(0.95, 0.92, 100.0, 100.0, replay_collider_kind::BOX) - 0.95).abs() < 1e-5);
        assert!(
            (shape_normalized_r(1.0, 0.0, 50.0, 150.0, replay_collider_kind::CAPSULE) - 1.0).abs()
                < 1e-4
        );
        assert!(
            (shape_normalized_r(0.0, 1.0, 50.0, 150.0, replay_collider_kind::CAPSULE) - 1.0).abs()
                < 1e-4
        );
    }

    #[test]
    fn test_tracking_grid_robust_normalization_keeps_non_peak_visible() {
        use crate::types::TrackingHeatmapGrid;
        // 模拟 Air Pure：24×24 网格里 575 个 cell 各 22 样本，单个热点 10237 样本（39.5%）。
        let gs = 24_u16;
        let mut cells = vec![22_u32; gs as usize * gs as usize];
        cells[14 * gs as usize + 9] = 10_237;
        let grid = TrackingHeatmapGrid {
            grid_size: gs,
            extent_r: 2.5,
            total_samples: 50_930,
            in_bounds_samples: 25_889,
            cells,
        };
        let len = FIELD_SIZE * FIELD_SIZE;
        let mut in_field = vec![0.0_f32; len];
        let mut out_field = vec![0.0_f32; len];
        populate_from_density_grid(
            &grid,
            replay_collider_kind::CAPSULE,
            1.0,
            1.2,
            &mut in_field,
            &mut out_field,
        );

        let in_visible = in_field.iter().filter(|v| **v > 0.10).count();
        let out_visible = out_field.iter().filter(|v| **v > 0.04).count();
        assert!(
            in_visible > 1500,
            "靶内非峰值区域不应被单个 10237 热点压成透明，可见像素仅 {in_visible}"
        );
        assert!(
            out_visible > 80,
            "靶外脱靶场应独立归一化后仍然可见，可见像素仅 {out_visible}"
        );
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

    #[test]
    fn test_aimlabs_heatmap_uses_high_contrast_palette_for_all_presets() {
        use crate::gui::settings::{apply_accent_preset, AccentPreset, AppSettings};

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

        let mut baseline_pixels: Option<Vec<Color32>> = None;
        for preset in AccentPreset::ALL {
            let settings = AppSettings {
                accent_preset: preset,
                ..Default::default()
            };
            apply_accent_preset(&settings);

            let (img, mode) =
                build_aimlabs_heatmap_image(&click_report, ShotFilter::All, false);
            assert_eq!(mode, AimlabsSourceMode::ClickScatter);

            let center_px =
                img.pixels[(AIMLABS_TEX_SIZE / 2) * AIMLABS_TEX_SIZE + AIMLABS_TEX_SIZE / 2];
            assert!(
                center_px.r() > 200 && center_px.b() > 160 && center_px.g() < 180,
                "预设 {:?} 的靶心热点应保持高辨识度霓虹品红/粉，实际 {:?}",
                preset,
                center_px
            );

            if let Some(prev) = &baseline_pixels {
                assert_eq!(
                    &img.pixels, prev,
                    "预设 {:?} 的热力图像素应与基准完全一致",
                    preset
                );
            } else {
                baseline_pixels = Some(img.pixels);
            }
        }

        // 恢复默认全局主题色，避免影响其他并发测试
        apply_accent_preset(&AppSettings::default());
    }
}
