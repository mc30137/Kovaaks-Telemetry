use serde::{Deserialize, Serialize};

pub const MAX_TRACKED_BOTS: usize = 16;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct BotSnapshot {
    pub actor_id: u64,
    pub pos: [f32; 3],       // UE4 左手系世界坐标 (X, Y, Z) 单位: cm (+X前, +Y右, +Z上)
    pub vel: [f32; 3],       // 世界速度矢量 (Vx, Vy, Vz) 单位: cm/s
    pub radius: f32,         // 碰撞体水平半径 R (cm)
    pub half_height: f32,    // 碰撞体垂直半高 H (cm，球体则 H = R)
    pub health: f32,
    pub max_health: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct WorldFrameSnapshot {
    pub timestamp_ms: f64,      // 相对对局开始的毫秒数 (500Hz, dt ≈ 2.0ms)
    pub cam_pos: [f32; 3],      // 玩家相机世界坐标 (X, Y, Z) cm
    pub cam_rot: [f32; 3],      // [Pitch, Yaw, Roll] 单位: 度 (Pitch向上为正, Yaw顺时针向右为正)
    pub cam_fov: f32,           // 水平 FOV (如 103.0)
    pub mouse_dx: i32,          // 本 2ms 窗口内累计 RawInput X counts
    pub mouse_dy: i32,          // 本 2ms 窗口内累计 RawInput Y counts
    /// Cumulative received mouse WM_INPUT messages at sample time.
    #[serde(default)]
    pub raw_input_events: u64,
    #[serde(default)]
    pub capture_gap: bool,
    pub lmb_pressed: bool,
    pub shots_fired_total: u32,
    pub shots_hit_total: u32,
    pub damage_total: f32,
    pub active_bots_count: u8,
    pub bots: [BotSnapshot; 16],
}

impl Default for WorldFrameSnapshot {
    fn default() -> Self {
        Self {
            timestamp_ms: 0.0,
            cam_pos: [0.0; 3],
            cam_rot: [0.0; 3],
            cam_fov: 103.0,
            mouse_dx: 0,
            mouse_dy: 0,
            raw_input_events: 0,
            capture_gap: false,
            lmb_pressed: false,
            shots_fired_total: 0,
            shots_hit_total: 0,
            damage_total: 0.0,
            active_bots_count: 0,
            bots: [BotSnapshot::default(); 16],
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OfficialPerfSummary {
    /// Pause count and total paused seconds, when supplied by Stats.csv.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pauses: Option<(usize, f64)>,
    pub perf_file_matched: bool,
    pub scenario_name: String,
    pub scenario_hash: String,
    pub timestamp_utc: String,
    pub duration_sec: f64,
    pub official_shots_fired: u32,
    pub official_shots_hit: u32,
    pub official_kills: u32,
    pub official_score: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IntegrityCheck {
    /// True when shot coverage or the active-time window could not be reconciled.
    #[serde(default)]
    pub incomplete_frame_data: bool,
    pub perf_file_matched: bool,
    pub official_shots_fired: u32,
    pub telemetry_shots_fired: u32,
    pub official_shots_hit: u32,
    pub telemetry_shots_hit: u32,
    pub official_score: f32,
    /// 开局挂载盲窗基线补偿：首帧计数器已含、但帧窗口增量未覆盖的开火数（0 表示未补偿）
    #[serde(default)]
    pub opening_baseline_compensated_fired: u32,
    /// 开局挂载盲窗基线补偿：命中数补偿量（0 表示未补偿）
    #[serde(default)]
    pub opening_baseline_compensated_hit: u32,
}

impl IntegrityCheck {
    pub fn incomplete_frames(&self) -> bool {
        self.incomplete_frame_data
            || ((self.perf_file_matched || self.official_shots_fired > 0)
                && (self.telemetry_shots_fired != self.official_shots_fired
                    || self.telemetry_shots_hit != self.official_shots_hit))
    }
}

/// 对局使用的纯客观物理灵敏度元数据（不含任何主观评分或推荐建议）
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SensitivityMeta {
    pub dpi: u32,
    pub horizontal_sens: f32,
    pub sens_scale: String,
    pub cm_per_360: f32,
    pub source: String,
    /// 由 1000Hz RawInput ΔX 与 500Hz 视角 ΔYaw 实测线性回归反推的有效 cm/360°（0 表示样本不足）
    #[serde(default)]
    pub empirical_cm_per_360: f32,
    /// 实测 Yaw 增益线性回归决定系数 R²（[0.0, 1.0]，用于识别鼠标加速/非线性曲线）
    #[serde(default)]
    pub empirical_yaw_r2: f32,
    /// 实测疑似存在鼠标加速或非线性缩放（样本充分且 R² < 0.94）
    #[serde(default)]
    pub accel_suspected: bool,
    /// 对局开始与结束快照检测到灵敏度中途发生变更（灵敏度实验聚合应剔除此局）
    #[serde(default)]
    pub mid_run_changed: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionMeta {
    pub scenario_name: String,
    pub scenario_hash: String,
    pub timestamp_utc: String,
    pub duration_sec: f64,
    pub sampling_rate_hz: f32,
    pub raw_input_rate_hz: f32,
    pub fov_horizontal: f32,
    pub integrity_check: IntegrityCheck,
    /// 可选：当前对局采纳的纯客观灵敏度元数据（旧 JSON 缺失时为 `None`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitivity: Option<SensitivityMeta>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OverallSummary {
    pub accuracy_pct: f32,
    pub kills_total: u32,
    pub avg_ttk_ms: f32,
    pub median_ttk_ms: f32,
    pub p90_ttk_ms: f32,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct UvPoint {
    pub u: f32,
    pub v: f32,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct SpreadStd {
    pub u_std: f32,
    pub v_std: f32,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct QuadrantDistributionPct {
    pub top_right: f32,
    pub top_left: f32,
    pub bottom_left: f32,
    pub bottom_right: f32,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct RadialZonePct {
    #[serde(rename = "bullseye_0_to_0.33")]
    pub bullseye_0_to_0_33: f32,
    #[serde(rename = "inner_ring_0.33_to_0.66")]
    pub inner_ring_0_33_to_0_66: f32,
    #[serde(rename = "outer_edge_0.66_to_1.0")]
    pub outer_edge_0_66_to_1_0: f32,
    #[serde(rename = "near_miss_1.0_to_1.5")]
    pub near_miss_1_0_to_1_5: f32,
    #[serde(rename = "far_miss_gt_1.5")]
    pub far_miss_gt_1_5: f32,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct MissDirectionRoseDeg {
    #[serde(rename = "E_0")]
    pub e_0: f32,
    #[serde(rename = "NE_45")]
    pub ne_45: f32,
    #[serde(rename = "N_90")]
    pub n_90: f32,
    #[serde(rename = "NW_135")]
    pub nw_135: f32,
    #[serde(rename = "W_180")]
    pub w_180: f32,
    #[serde(rename = "SW_225")]
    pub sw_225: f32,
    #[serde(rename = "S_270")]
    pub s_270: f32,
    #[serde(rename = "SE_315")]
    pub se_315: f32,
}

/// 连续跟枪 / 光束会话的 2D 靶面停留密度网格（归一化视图切平面 `(u_norm, v_norm)`）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrackingHeatmapGrid {
    /// 网格边长（默认 24，对应 `24 × 24 = 576` 格）
    pub grid_size: u16,
    /// 网格覆盖半宽（归一化靶半径倍率，默认 2.5，对应 `u, v ∈ [-2.5, +2.5]`）
    pub extent_r: f32,
    /// 纳入统计的总有效采样帧/事件数（用于计算每格停留占比 %）
    pub total_samples: u32,
    /// 落入 `[-extent_r, +extent_r]^2` 网格内的有效样本数
    pub in_bounds_samples: u32,
    /// 行优先计数数组（长度 `grid_size * grid_size`）：
    /// `row = 0` 对应顶部 `+extent_r`，`row = grid_size - 1` 对应底部 `-extent_r`；
    /// `col = 0` 对应左侧 `-extent_r`，`col = grid_size - 1` 对应右侧 `+extent_r`。
    pub cells: Vec<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccuracyHeatmap {
    pub coordinate_system: String,
    pub hit_centroid: UvPoint,
    pub miss_centroid: UvPoint,
    pub spread_std: SpreadStd,
    pub quadrant_distribution_pct: QuadrantDistributionPct,
    pub radial_zone_pct: RadialZonePct,
    pub miss_direction_rose_deg: MissDirectionRoseDeg,
    /// 连续跟枪 / 光束会话的 2D 靶面停留密度网格（旧 JSON 缺失时反序列化为 `None`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking_density_grid: Option<TrackingHeatmapGrid>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct InitialLandingClassificationPct {
    pub on_target_initial: f32,
    pub overshoot: f32,
    pub undershoot: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FlickKinetics {
    pub total_flicks_analyzed: u32,
    pub avg_flick_angle_deg: f32,
    pub avg_peak_angular_velocity_deg_s: f32,
    pub initial_landing_classification_pct: InitialLandingClassificationPct,
    pub avg_overshoot_magnitude_deg: f32,
    pub avg_undershoot_magnitude_deg: f32,
    pub avg_micro_correction_duration_ms: f32,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ReactionTimeFunnelMs {
    pub ttfm_visual_confirmation_avg: f32,
    pub primary_flick_transit_avg: f32,
    pub micro_correction_avg: f32,
    pub trigger_confirmation_delay_avg: f32,
    pub total_ttfs_avg: f32,
}

/// 跟枪八方向（按目标瞬时屏幕运动方向划分）单扇区动力学统计
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct TrackingDirectionalSectorStats {
    /// 落入该目标运动方向扇区的有效跟靶帧数（目标角速度 >= 3°/s）
    pub sample_frames: u32,
    /// 该扇区累计有效跟靶时长（秒）
    pub duration_sec: f32,
    /// 在靶率 On-Target（%，`r_norm <= 1.0` 帧占比）
    pub time_on_target_pct: f32,
    /// 稳态同向速度增益均值 Velocity Gain（1.0 = 同步，<1.0 滞后，>1.0 超前）
    pub velocity_gain_mean: f32,
    /// 稳态角度误差 RMSE（度，越低越稳）
    pub rmse_deg: f32,
    /// 目标在该方向运动时的平均角速度（°/s）
    pub avg_target_speed_deg_s: f32,
    /// 滞后占比（%，稳态速度增益 < 0.85 的帧占比）
    pub lag_pct: f32,
    /// 超前占比（%，稳态速度增益 > 1.15 的帧占比）
    pub lead_pct: f32,
}

/// 跟枪八方向极坐标各向异性统计（按目标瞬时运动方向 E/NE/N/NW/W/SW/S/SE 划分）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrackingDirectional8Way {
    #[serde(rename = "E")]
    pub e: TrackingDirectionalSectorStats,
    #[serde(rename = "NE")]
    pub ne: TrackingDirectionalSectorStats,
    #[serde(rename = "N")]
    pub n: TrackingDirectionalSectorStats,
    #[serde(rename = "NW")]
    pub nw: TrackingDirectionalSectorStats,
    #[serde(rename = "W")]
    pub w: TrackingDirectionalSectorStats,
    #[serde(rename = "SW")]
    pub sw: TrackingDirectionalSectorStats,
    #[serde(rename = "S")]
    pub s: TrackingDirectionalSectorStats,
    #[serde(rename = "SE")]
    pub se: TrackingDirectionalSectorStats,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrackingAnalysis {
    pub applicable: bool,
    pub velocity_gain_mean: f32,
    pub velocity_gain_p25_p75: Option<[f32; 2]>,
    pub reversal_reaction_latency_ms_avg: f32,
    pub steady_state_rmse_deg: f32,
    pub time_on_target_pct: f32,
    /// 按目标瞬时运动方向划分的八方向跟枪动力学统计（旧 JSON 缺失时反序列化为 `None`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directional_8way: Option<TrackingDirectional8Way>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClickDisturbance {
    pub avg_pre_click_12ms_drift_norm: f32,
    pub click_tension_induced_misses_count: u32,
    pub dominant_pull_direction: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SmoothnessAndMechanics {
    pub log_dimensionless_jerk_avg: f32,
    pub velocity_cv_steady: f32,
    pub high_freq_tremor_8_25hz_power_ratio: f32,
    pub click_disturbance: ClickDisturbance,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct TargetSwitching {
    pub avg_path_efficiency_ratio: f32,
    pub avg_overkill_stop_delay_ms: f32,
    pub nearest_neighbor_selection_optimality_pct: f32,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct DirectionalSectorStats {
    pub count: u32,
    pub acc_pct: f32,
    pub overshoot_pct: f32,
    pub undershoot_pct: f32,
    pub avg_peak_vel: f32,
    pub path_eff: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DirectionalAnisotropy8Way {
    #[serde(rename = "E")]
    pub e: DirectionalSectorStats,
    #[serde(rename = "NE")]
    pub ne: DirectionalSectorStats,
    #[serde(rename = "N")]
    pub n: DirectionalSectorStats,
    #[serde(rename = "NW")]
    pub nw: DirectionalSectorStats,
    #[serde(rename = "W")]
    pub w: DirectionalSectorStats,
    #[serde(rename = "SW")]
    pub sw: DirectionalSectorStats,
    #[serde(rename = "S")]
    pub s: DirectionalSectorStats,
    #[serde(rename = "SE")]
    pub se: DirectionalSectorStats,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FatigueSegment {
    pub window_sec: [f64; 2],
    pub acc_pct: f32,
    pub avg_ttk_ms: f32,
    pub ldlj: f32,
    pub ttfm_ms: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShotEventRecord {
    pub shot_id: u32,
    pub t_ms: f64,
    pub is_hit: bool,
    pub u_norm: f32,
    pub v_norm: f32,
    pub r_norm: f32,
    pub target_dist_cm: f32,
    pub target_radius_cm: f32,
    pub flick_angle_deg: f32,
    pub direction_sector: String,
    pub ttfm_ms: f32,
    pub primary_flick_ms: f32,
    pub micro_corr_ms: f32,
    pub trigger_delay_ms: f32,
    pub landing_type: String,
    pub landing_ratio: f32,
    pub path_eff: f32,
    pub pre_click_drift_norm: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AiCoachSessionReport {
    pub schema_version: String,
    pub session_meta: SessionMeta,
    pub overall_summary: OverallSummary,
    pub accuracy_heatmap: AccuracyHeatmap,
    pub flick_kinetics: FlickKinetics,
    pub reaction_time_funnel_ms: ReactionTimeFunnelMs,
    pub tracking_analysis: TrackingAnalysis,
    pub smoothness_and_mechanics: SmoothnessAndMechanics,
    pub target_switching: TargetSwitching,
    pub directional_anisotropy_8way: DirectionalAnisotropy8Way,
    pub intra_run_fatigue_segments: Vec<FatigueSegment>,
    pub shot_events: Vec<ShotEventRecord>,
    /// 是否为连续光束武器跟靶会话（基于计数器批量写入特征判定；为 true 时不产出离散甩枪与点击牵拉指标）
    #[serde(default)]
    pub is_beam_tracking_session: bool,
}
