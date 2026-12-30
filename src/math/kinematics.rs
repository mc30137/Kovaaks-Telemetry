use crate::math::projection_3d::wrap_angle_deg;
use crate::types::WorldFrameSnapshot;
use rustfft::{num_complex::Complex, FftPlanner};

/// 逐帧运动学解算结果
#[derive(Debug, Clone)]
pub struct KinematicsSeries {
    pub timestamps_ms: Vec<f64>,
    pub dt_sec: f64,
    pub sampling_rate_hz: f64,
    pub pitch_deg: Vec<f64>,
    pub unwrapped_yaw_deg: Vec<f64>,
    /// 5 点 Savitzky-Golay 平滑后的角速度 (deg/s)
    pub pitch_vel_deg_s: Vec<f64>,
    pub yaw_vel_deg_s: Vec<f64>,
    /// 有效水平角速度 yaw_dot * cos(pitch) (deg/s)
    pub yaw_eff_vel_deg_s: Vec<f64>,
    /// 合成标量角速度 ω(t) = sqrt((yaw_dot*cos(pitch))^2 + pitch_dot^2) (deg/s)
    pub angular_speed_deg_s: Vec<f64>,
    /// 2D 角加速度 (deg/s^2)
    pub pitch_acc_deg_s2: Vec<f64>,
    pub yaw_eff_acc_deg_s2: Vec<f64>,
    pub angular_acc_deg_s2: Vec<f64>,
    /// 2D 加加速度 Jerk (deg/s^3)
    pub pitch_jerk_deg_s3: Vec<f64>,
    pub yaw_eff_jerk_deg_s3: Vec<f64>,
    pub angular_jerk_deg_s3: Vec<f64>,
}

/// Yaw 跨 ±180° 解缠绕（Angle Unwrapping）
pub fn unwrap_yaw_angles(frames: &[WorldFrameSnapshot]) -> Vec<f64> {
    if frames.is_empty() {
        return Vec::new();
    }
    let mut unwrapped = Vec::with_capacity(frames.len());
    let mut acc = frames[0].cam_rot[1] as f64;
    unwrapped.push(acc);
    for i in 1..frames.len() {
        let yaw = frames[i].cam_rot[1] as f64;
        // 缺测之后重新起算，否则单个 NaN 会污染余下整局。
        if acc.is_finite() {
            acc += wrap_angle_deg(yaw - frames[i - 1].cam_rot[1] as f64);
        } else {
            acc = yaw;
        }
        unwrapped.push(acc);
    }
    unwrapped
}

/// 5 点 Savitzky-Golay 平滑滤波（0 阶，系数 [-3, 12, 17, 12, -3] / 35）
pub fn savgol_5pt_smooth(data: &[f64]) -> Vec<f64> {
    let n = data.len();
    if n < 5 {
        return data.to_vec();
    }
    let mut out = data.to_vec();
    for i in 2..(n - 2) {
        out[i] = (-3.0 * data[i - 2] + 12.0 * data[i - 1] + 17.0 * data[i] + 12.0 * data[i + 1]
            - 3.0 * data[i + 2])
            / 35.0;
    }
    out
}

/// 5 点 Savitzky-Golay 一阶导数（二次多项式拟合，系数 [-2, -1, 0, 1, 2] / (10 * dt)）
pub fn savgol_5pt_deriv1(data: &[f64], dt: f64) -> Vec<f64> {
    let n = data.len();
    if n == 0 || dt <= 1e-12 {
        return vec![0.0; n];
    }
    if n == 1 {
        return vec![0.0];
    }
    let mut out = vec![0.0; n];
    if n < 5 {
        for i in 0..n {
            out[i] = if i == 0 {
                (data[1] - data[0]) / dt
            } else if i == n - 1 {
                (data[n - 1] - data[n - 2]) / dt
            } else {
                (data[i + 1] - data[i - 1]) / (2.0 * dt)
            };
        }
        return out;
    }

    // 边界点使用高阶单边/中心差分
    out[0] = (-3.0 * data[0] + 4.0 * data[1] - data[2]) / (2.0 * dt);
    out[1] = (data[2] - data[0]) / (2.0 * dt);

    let denom = 10.0 * dt;
    for i in 2..(n - 2) {
        out[i] = (-2.0 * data[i - 2] - data[i - 1] + data[i + 1] + 2.0 * data[i + 2]) / denom;
    }

    out[n - 2] = (data[n - 1] - data[n - 3]) / (2.0 * dt);
    out[n - 1] = (3.0 * data[n - 1] - 4.0 * data[n - 2] + data[n - 3]) / (2.0 * dt);
    out
}

/// 5 点 Savitzky-Golay 二阶导数（二次多项式拟合，系数 [2, -1, -2, -1, 2] / (7 * dt^2)）
pub fn savgol_5pt_deriv2(data: &[f64], dt: f64) -> Vec<f64> {
    let n = data.len();
    if n < 3 || dt <= 1e-12 {
        return vec![0.0; n];
    }
    let mut out = vec![0.0; n];
    let dt2 = dt * dt;
    if n < 5 {
        for i in 1..(n - 1) {
            out[i] = (data[i - 1] - 2.0 * data[i] + data[i + 1]) / dt2;
        }
        out[0] = out[1];
        out[n - 1] = out[n - 2];
        return out;
    }

    let denom = 7.0 * dt2;
    for i in 2..(n - 2) {
        out[i] = (2.0 * data[i - 2] - data[i - 1] - 2.0 * data[i] - data[i + 1]
            + 2.0 * data[i + 2])
            / denom;
    }
    out[1] = (data[0] - 2.0 * data[1] + data[2]) / dt2;
    out[0] = out[1];
    out[n - 2] = (data[n - 3] - 2.0 * data[n - 2] + data[n - 1]) / dt2;
    out[n - 1] = out[n - 2];
    out
}

/// 估算稳健采样周期 dt（秒），使用中位数避免丢帧尖峰干扰
pub fn estimate_dt_sec(frames: &[WorldFrameSnapshot]) -> f64 {
    if frames.len() < 2 {
        return 0.002; // 默认 500Hz
    }
    let mut dts: Vec<f64> = frames
        .windows(2)
        .map(|w| (w[1].timestamp_ms - w[0].timestamp_ms) * 1e-3)
        .filter(|&dt| dt > 1e-6 && dt < 0.5)
        .collect();
    if dts.is_empty() {
        return 0.002;
    }
    dts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    dts[dts.len() / 2]
}

/// 跟靶、运动学和点击前窗口共用的采样连续性判据；不跨断档、回拨或超长间隔。
pub(crate) fn continuous_interval_ms(
    prev: &WorldFrameSnapshot,
    next: &WorldFrameSnapshot,
    nominal_ms: f64,
) -> Option<f64> {
    let dt = next.timestamp_ms - prev.timestamp_ms;
    (!next.capture_gap
        && dt > 0.0
        && dt <= 5.0 * nominal_ms
        && prev.cam_rot[0].is_finite()
        && prev.cam_rot[1].is_finite()
        && next.cam_rot[0].is_finite()
        && next.cam_rot[1].is_finite())
    .then_some(dt)
}

/// 完整计算对局逐帧运动学（解缠绕 + 5点 SG 平滑求导：角速度、角加速度、Jerk）
pub fn compute_kinematics(frames: &[WorldFrameSnapshot]) -> KinematicsSeries {
    let n = frames.len();
    let dt_sec = estimate_dt_sec(frames);
    let sampling_rate_hz = if dt_sec > 1e-9 { 1.0 / dt_sec } else { 500.0 };

    let timestamps_ms: Vec<f64> = frames.iter().map(|f| f.timestamp_ms).collect();
    let raw_pitch: Vec<f64> = frames.iter().map(|f| f.cam_rot[0] as f64).collect();
    let raw_yaw = unwrap_yaw_angles(frames);

    // 先按真实采样时间切段。SG 的平滑及各阶差分都不得将缺口间的位移压成一帧。
    let mut boundaries = vec![0];
    for (i, pair) in frames.windows(2).enumerate() {
        if continuous_interval_ms(&pair[0], &pair[1], dt_sec * 1000.).is_none() {
            boundaries.push(i + 1);
        }
    }
    boundaries.push(n);
    let per_segment = |values: &[f64], pass: &dyn Fn(&[f64]) -> Vec<f64>| {
        if boundaries.len() == 2 {
            return pass(values);
        }
        let mut output = Vec::with_capacity(n);
        for range in boundaries.windows(2) {
            output.extend(pass(&values[range[0]..range[1]]));
        }
        output
    };
    let deriv1 = |v: &[f64]| savgol_5pt_deriv1(v, dt_sec);
    let deriv2 = |v: &[f64]| savgol_5pt_deriv2(v, dt_sec);
    let pitch_smooth = per_segment(&raw_pitch, &savgol_5pt_smooth);
    let yaw_smooth = per_segment(&raw_yaw, &savgol_5pt_smooth);
    let pitch_vel = per_segment(&pitch_smooth, &deriv1);
    let yaw_vel = per_segment(&yaw_smooth, &deriv1);

    let mut yaw_eff_vel = Vec::with_capacity(n);
    let mut angular_speed = Vec::with_capacity(n);
    for i in 0..n {
        let cp = pitch_smooth[i].to_radians().cos();
        let vy_eff = yaw_vel[i] * cp;
        let vp = pitch_vel[i];
        yaw_eff_vel.push(vy_eff);
        angular_speed.push((vy_eff * vy_eff + vp * vp).sqrt());
    }

    let pitch_acc = per_segment(&pitch_smooth, &deriv2);
    let yaw_acc_raw = per_segment(&yaw_smooth, &deriv2);
    let mut yaw_eff_acc = Vec::with_capacity(n);
    let mut angular_acc = Vec::with_capacity(n);
    for i in 0..n {
        let cp = pitch_smooth[i].to_radians().cos();
        let ay_eff = yaw_acc_raw[i] * cp;
        let ap = pitch_acc[i];
        yaw_eff_acc.push(ay_eff);
        angular_acc.push((ay_eff * ay_eff + ap * ap).sqrt());
    }

    // 对平滑后的角加速度施加 5 点 SG 一阶导数，抑制三阶差分高频放大
    let pitch_jerk = per_segment(&pitch_acc, &deriv1);
    let yaw_eff_jerk = per_segment(&yaw_eff_acc, &deriv1);
    let mut angular_jerk = Vec::with_capacity(n);
    for i in 0..n {
        angular_jerk
            .push((yaw_eff_jerk[i] * yaw_eff_jerk[i] + pitch_jerk[i] * pitch_jerk[i]).sqrt());
    }

    KinematicsSeries {
        timestamps_ms,
        dt_sec,
        sampling_rate_hz,
        pitch_deg: pitch_smooth,
        unwrapped_yaw_deg: yaw_smooth,
        pitch_vel_deg_s: pitch_vel,
        yaw_vel_deg_s: yaw_vel,
        yaw_eff_vel_deg_s: yaw_eff_vel,
        angular_speed_deg_s: angular_speed,
        pitch_acc_deg_s2: pitch_acc,
        yaw_eff_acc_deg_s2: yaw_eff_acc,
        angular_acc_deg_s2: angular_acc,
        pitch_jerk_deg_s3: pitch_jerk,
        yaw_eff_jerk_deg_s3: yaw_eff_jerk,
        angular_jerk_deg_s3: angular_jerk,
    }
}

/// 计算区间 [start_idx, end_idx] 的无量纲对数加加速度（LDLJ, Balasubramanian 2015）：
/// LDLJ = -ln( (D^3 / v_peak^2) * ∫ ||j(t)||^2 dt )
pub fn compute_ldlj(kin: &KinematicsSeries, start_idx: usize, end_idx: usize) -> Option<f64> {
    if end_idx.saturating_sub(start_idx) <= 2
        || end_idx >= kin.timestamps_ms.len()
        || end_idx >= kin.angular_speed_deg_s.len()
        || end_idx >= kin.angular_jerk_deg_s3.len()
    {
        return None;
    }
    let duration_s = (kin.timestamps_ms[end_idx] - kin.timestamps_ms[start_idx]) * 1e-3;
    if duration_s <= 1e-4 {
        return None;
    }

    let mut v_peak = 0.0_f64;
    for &speed in kin
        .angular_speed_deg_s
        .iter()
        .take(end_idx + 1)
        .skip(start_idx)
    {
        if !speed.is_finite() {
            return None;
        }
        if speed > v_peak {
            v_peak = speed;
        }
    }
    if v_peak <= 1e-3 {
        return None;
    }

    // 梯形数值积分 ∫ ||j(t)||^2 dt
    let mut jerk_sq_integral = 0.0_f64;
    for i in start_idx..end_idx {
        let dt = (kin.timestamps_ms[i + 1] - kin.timestamps_ms[i]) * 1e-3;
        if !dt.is_finite() {
            return None;
        }
        let dt = dt.max(0.0);
        let j0_sq = kin.angular_jerk_deg_s3[i] * kin.angular_jerk_deg_s3[i];
        let j1_sq = kin.angular_jerk_deg_s3[i + 1] * kin.angular_jerk_deg_s3[i + 1];
        jerk_sq_integral += 0.5 * (j0_sq + j1_sq) * dt;
    }

    let dimensionless_jerk = (duration_s.powi(3) / (v_peak * v_peak)) * jerk_sq_integral;
    if dimensionless_jerk <= 1e-12 || !dimensionless_jerk.is_finite() {
        return None;
    }
    Some(-dimensionless_jerk.ln())
}

/// 线性去趋势（Linear Detrend）
pub fn linear_detrend(signal: &[f64]) -> Vec<f64> {
    let n = signal.len();
    if n < 2 {
        return vec![0.0; n];
    }
    let nf = n as f64;
    let sum_x = (nf - 1.0) * nf * 0.5;
    let sum_x2 = (nf - 1.0) * nf * (2.0 * nf - 1.0) / 6.0;
    let mut sum_y = 0.0;
    let mut sum_xy = 0.0;
    for (i, &y) in signal.iter().enumerate() {
        let x = i as f64;
        sum_y += y;
        sum_xy += x * y;
    }
    let denom = nf * sum_x2 - sum_x * sum_x;
    if denom.abs() <= 1e-12 {
        let mean = sum_y / nf;
        return signal.iter().map(|&y| y - mean).collect();
    }
    let slope = (nf * sum_xy - sum_x * sum_y) / denom;
    let intercept = (sum_y - slope * sum_x) / nf;
    signal
        .iter()
        .enumerate()
        .map(|(i, &y)| y - (intercept + slope * (i as f64)))
        .collect()
}

/// 线性去趋势 + 汉宁窗 + rustfft 计算 8~25 Hz 与 0.5~25 Hz 震颤功率比 R_tremor
pub fn compute_tremor_power_ratio(signal: &[f64], sampling_rate_hz: f64) -> f32 {
    tremor_ratio_for_axes(&[(signal, 0.)], sampling_rate_hz)
}

/// 分轴计算有符号速度频谱再累加功率。先取速度模会把单轴往返的基频翻倍。
/// 每轴同时提供速度平方和的分辨下限；不从低于输入精度的残差推断频率。
pub(crate) fn tremor_ratio_for_axes(axes: &[(&[f64], f64)], sampling_rate_hz: f64) -> f32 {
    let n = axes.first().map_or(0, |(axis, _)| axis.len());
    if n < 16 || sampling_rate_hz <= 50.0 || axes.iter().any(|(axis, _)| axis.len() != n) {
        return 0.0;
    }

    let n_fft = n.next_power_of_two();
    let mut buffer = vec![Complex::default(); n_fft];
    let fft = FftPlanner::<f64>::new().plan_fft_forward(n_fft);
    let df = sampling_rate_hz / n_fft as f64;
    let mut power_8_25 = 0.0;
    let mut power_0_5_25 = 0.0;

    for &(signal, resolution_sq) in axes {
        let detrended = linear_detrend(signal);
        if detrended.iter().map(|v| v * v).sum::<f64>() <= resolution_sq {
            continue;
        }
        for (i, y) in detrended.into_iter().enumerate() {
            let hann = 0.5 * (1.0 - (std::f64::consts::TAU * i as f64 / (n - 1) as f64).cos());
            buffer[i] = Complex::new(y * hann, 0.0);
        }
        buffer[n..].fill(Complex::default());
        fft.process(&mut buffer);
        for (k, bin) in buffer.iter().enumerate().take(n_fft / 2 + 1).skip(1) {
            let freq = k as f64 * df;
            if freq > 25.0 {
                break;
            }
            if freq >= 0.5 {
                let p = bin.norm_sqr();
                power_0_5_25 += p;
                if freq >= 8.0 {
                    power_8_25 += p;
                }
            }
        }
    }

    if !power_0_5_25.is_finite() || power_0_5_25 <= 1e-12 {
        0.0
    } else {
        (power_8_25 / power_0_5_25).clamp(0.0, 1.0) as f32
    }
}
