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
    /// 碰撞体几何形态：0 = Sphere (`replay_collider_kind::SPHERE`), 1 = Capsule (`CAPSULE`), 2 = Box (`BOX`)。
    /// 旧 JSON 或合成测试字面量缺省为 0（Sphere）。
    #[serde(default)]
    pub collider_kind: u8,
}

/// 单帧武器计数器的内存读取质量状态（区分实读与 250ms 缓存保持）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum CounterReadQuality {
    /// 未读到武器实例、读失败已超时（>= 250ms）或无存活靶标回落零值
    #[default]
    Invalid = 0,
    /// 本帧 ReadProcessMemory 实际成功读取到武器计数器
    LiveRead = 1,
    /// 局中瞬时读失败（< 250ms），沿用上一次有效读数（不可当成真实停火）
    HeldFallback = 2,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct WorldFrameSnapshot {
    pub timestamp_ms: f64,      // 相对对局开始的毫秒数 (500Hz, dt ≈ 2.0ms)
    pub cam_pos: [f32; 3],      // 玩家相机世界坐标 (X, Y, Z) cm
    pub cam_rot: [f32; 3],      // [Pitch, Yaw, Roll] 单位: 度 (Pitch向上为正, Yaw顺时针向右为正)
    pub cam_fov: f32,           // 水平 FOV (如 103.0)
    pub mouse_dx: i32,          // 本 2ms 窗口内累计 RawInput X counts
    pub mouse_dy: i32,          // 本 2ms 窗口内累计 RawInput Y counts
    /// 采样时刻累计收到的鼠标 `WM_INPUT` 事件总数
    #[serde(default)]
    pub raw_input_events: u64,
    /// 标记存在缺帧、溢写失败或未确认暂停等采集断档
    #[serde(default)]
    pub capture_gap: bool,
    pub lmb_pressed: bool,
    pub shots_fired_total: u32,
    pub shots_hit_total: u32,
    pub damage_total: f32,
    pub active_bots_count: u8,
    pub bots: [BotSnapshot; 16],
    /// 本帧计数器有实测读数或同一武器的短时保持值。
    #[serde(default = "default_true")]
    pub weapon_counter_valid: bool,
    /// 细粒度计数器读取质量；旧快照缺省按 `weapon_counter_valid` 推断。
    #[serde(default)]
    pub weapon_counter_quality: CounterReadQuality,
    /// 采样时的武器实例地址，旧帧缺省为零。
    #[serde(default)]
    pub weapon_actor_id: u64,
}

impl WorldFrameSnapshot {
    /// 返回兼容旧快照与合成字面量的有效读取质量：
    /// - `weapon_counter_valid == false` 一律视为 `Invalid`；
    /// - 旧数据/字面量仅置 `weapon_counter_valid = true` 且 `weapon_counter_quality` 为默认 `Invalid` 时，视为 `LiveRead`。
    #[inline]
    pub fn effective_counter_quality(&self) -> CounterReadQuality {
        if !self.weapon_counter_valid {
            CounterReadQuality::Invalid
        } else if self.weapon_counter_quality == CounterReadQuality::Invalid {
            CounterReadQuality::LiveRead
        } else {
            self.weapon_counter_quality
        }
    }
}

fn default_true() -> bool {
    true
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
            weapon_counter_valid: true,
            weapon_counter_quality: CounterReadQuality::LiveRead,
            weapon_actor_id: 0,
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
    /// `Stats.csv` 提供的暂停次数与总暂停秒数
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pauses: Option<(usize, f64)>,
    /// Positive native .perf pause evidence, even if CSV duration is unavailable.
    #[serde(default)]
    pub pause_detected: bool,
    /// Internal acquisition/export proof: this frame sequence has had official
    /// pause time removed after reconciling the detected intervals. Never infer
    /// successful folding from an apparent duration or persist it in raw summaries.
    #[serde(skip)]
    pub pause_time_removed: bool,
    pub perf_file_matched: bool,
    pub scenario_name: String,
    pub scenario_hash: String,
    pub timestamp_utc: String,
    pub duration_sec: f64,
    /// Stats.csv 实测的活动时长：墙钟结束（或末杀）减官方暂停秒数（0 表示未解析到；历史字段名保留）
    #[serde(default)]
    pub csv_wall_duration_sec: f64,
    /// Stats.csv 的 Fight Time 秒数（无法计算墙钟时长时的回退值）
    #[serde(default)]
    pub csv_fight_time_sec: f64,
    /// `.perf` 原始场景预算时长（如 Air Pure 的 1000s）；`duration_sec` 被 Stats.csv 修正后，
    /// 此字段保留原始预算供 GUI 显示“实测时长 / 场景预算”，0 表示无偏差或旧数据。
    #[serde(default)]
    pub scenario_budget_sec: f64,
    pub official_shots_fired: u32,
    pub official_shots_hit: u32,
    pub official_kills: u32,
    pub official_score: f32,
    /// 相对挑战开始的击杀墙钟毫秒数，包含暂停。
    #[serde(default)]
    pub csv_kill_timestamps_ms: Vec<f64>,
    /// 回合结束的 Unix 墙钟毫秒数。
    #[serde(default)]
    pub wall_end_epoch_ms: Option<i64>,
    /// 官方成绩明确给出了击杀数或有效击杀行。
    #[serde(default)]
    pub official_kills_verified: bool,
}

pub(crate) fn has_pause_evidence(detected: bool, pauses: Option<(usize, f64)>) -> bool {
    detected || pauses.is_some_and(|(n, t)| n > 0 || t > 0.0)
}

impl OfficialPerfSummary {
    pub fn has_pause(&self) -> bool {
        has_pause_evidence(self.pause_detected, self.pauses)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IntegrityCheck {
    /// 连续计数与离散射击证据混合或冲突。只限制逐发分析，不影响成绩资格。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mixed_weapon_mechanism: bool,
    /// 逐帧数据覆盖或有效训练时长无法对账时为真（保留官方成绩，跳过依赖完整轨迹的教练评分）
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
    /// 长预算场景缺少可独立核验的实测时长。
    #[serde(default)]
    pub duration_unverified: bool,
    /// Paused rounds are not a valid competitive or continuous-motion sample.
    #[serde(default)]
    pub pause_detected: bool,
    /// Official pause count and duration, distinct from captured frame span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub official_pauses: Option<(usize, f64)>,
    /// Captured span submitted for analysis, after any independently matched pause removal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analyzed_frame_span_sec: Option<f64>,
}

impl IntegrityCheck {
    pub fn has_pause(&self) -> bool {
        has_pause_evidence(self.pause_detected, self.official_pauses)
    }

    /// Unverified continuous-time metrics must not enter ratings or coach comparisons.
    pub fn frame_analysis_unavailable(&self) -> bool {
        self.analysis_unavailable_with_backfill(false)
    }

    /// RawInput 回填允许缺少逐帧对账，仍须核验连续时段。官方总数可独立展示。
    pub(crate) fn analysis_unavailable_with_backfill(&self, is_backfill: bool) -> bool {
        self.has_pause() || self.duration_unverified || (!is_backfill && self.incomplete_frames())
    }

    /// 判定该局逐帧数据是否不完整（显式缺帧标记，或已匹配官方成绩但遥测开火/命中计数对账不一致）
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
    /// 双向中位数一致时的水平旋转偏角，单位为度，逆时针为正。
    #[serde(default)]
    pub empirical_sensor_angle_deg: f32,
    /// 近水平右拉的启动偏角中位数（度）。
    #[serde(default)]
    pub sensor_angle_east_median_deg: f32,
    /// 近水平左拉的启动偏角中位数（度）。
    #[serde(default)]
    pub sensor_angle_west_median_deg: f32,
    /// 通过双向样本门槛的近水平拉枪总数。
    #[serde(default)]
    pub sensor_angle_sample_count: u32,
    /// 左右横拉偏角异号且相差至少三度。
    #[serde(default)]
    pub wrist_arc_suspected: bool,
    /// 垂直轴实测厘米／整圈；零表示缺少样本。
    #[serde(default)]
    pub empirical_pitch_cm_per_360: f32,
    /// 垂直轴角度与原始鼠标增量回归的决定系数。
    #[serde(default)]
    pub empirical_pitch_r2: f32,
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
    /// `.perf` 原始场景预算（仅当与 Stats.csv 实测时长偏差 > 5s 时非 0）；
    /// 用于区分“场景设定 1000s”与“本局实际只打 72s”，不得再把预算当实际时长。
    #[serde(default)]
    pub scenario_budget_sec: f64,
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

/// 单格记录有效开火数、命中数及以毫秒为单位的反应时间。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FovZoneCell {
    #[serde(default)]
    pub shots: u32,
    #[serde(default)]
    pub hits: u32,
    #[serde(default)]
    pub acc_pct: f32,
    #[serde(default)]
    pub avg_ttfm_ms: f32,
    #[serde(default)]
    pub avg_ttfs_ms: f32,
}

/// 视野从上至下、从左至右共十五格。旧记录按八方向估算时标记 estimated。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FovZoneHeatmapGrid {
    #[serde(default)]
    pub cells: Vec<FovZoneCell>,
    #[serde(default)]
    pub center_ttfm_ms: f32,
    #[serde(default)]
    pub peripheral_ttfm_ms: f32,
    #[serde(default)]
    pub estimated: bool,
}

/// 有同一靶标几何证据的空枪分类。占比单位为百分比，提前量与滞后量单位为毫秒。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MissTimingBreakdown {
    #[serde(default)]
    pub total_misses_analyzed: u32,
    #[serde(default)]
    pub early_click_pct: f32,
    #[serde(default)]
    pub late_click_pct: f32,
    #[serde(default)]
    pub trajectory_miss_pct: f32,
    #[serde(default)]
    pub avg_early_lead_ms: f32,
    #[serde(default)]
    pub avg_late_lag_ms: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccuracyHeatmap {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fov_zone_grid: Option<FovZoneHeatmapGrid>,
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
    /// 本局主目标的碰撞体几何形态：0 = Sphere, 1 = Capsule, 2 = Box（旧 JSON 缺省为 0）
    #[serde(default)]
    pub primary_collider_kind: u8,
    /// 本局主目标的垂直半高与水平半宽之比 (`half_height / radius`；旧 JSON 缺省 0.0，渲染层回退 1.0)
    #[serde(default)]
    pub primary_target_aspect: f32,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct InitialLandingClassificationPct {
    pub on_target_initial: f32,
    pub overshoot: f32,
    pub undershoot: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FlickKinetics {
    #[serde(default)]
    pub miss_timing_breakdown: MissTimingBreakdown,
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
    /// 全部观测时长中，准星位于半径 0.65 以内的百分比。
    #[serde(default)]
    pub core_tracking_pct: f32,
    /// 全部观测时长中，准星位于半径 (0.65, 1] 的百分比。
    #[serde(default)]
    pub edge_tracking_pct: f32,
    /// 新报告明确标注脱靶方位以位置而非速度分类；未标注的报告不能混入位置统计。
    #[serde(default)]
    pub exits_by_position: bool,
    /// 可测脱靶事件中，准星沿目标运动方向位于靶心前方的百分比（位置投影 > 0）。
    #[serde(default)]
    pub leading_exit_pct: f32,
    /// 可测脱靶事件中，准星沿目标运动方向位于靶心后方或重合的百分比（位置投影 <= 0）。
    #[serde(default)]
    pub lagging_exit_pct: f32,
    /// 滑出至第一次稳定回靶的平均毫秒数（连续三帧确认）。
    #[serde(default)]
    pub avg_reacquisition_ms: f32,
    /// 已配对水平折返中，准星在目标变向前 60 至后 75 毫秒内变向的百分比。
    #[serde(default)]
    pub anticipation_reversal_pct: f32,
    /// 在靶率的实际观测分母（毫秒）；旧报告缺省为零。
    #[serde(default)]
    pub observed_ms: f32,
    /// 有目标运动方向可供判断的脱靶次数。
    #[serde(default)]
    pub exit_count: u32,
    /// 重捕延迟在 8 至 2500 毫秒内的稳定回靶次数。
    #[serde(default)]
    pub reacquisition_count: u32,
    /// 成功配对的全部水平折返次数。
    #[serde(default)]
    pub reversal_count: u32,
    /// 已配对水平折返中，延迟至少 75 毫秒的次数。
    #[serde(default)]
    pub reactive_count: u32,
    pub applicable: bool,
    pub velocity_gain_mean: f32,
    pub velocity_gain_p25_p75: Option<[f32; 2]>,
    pub reversal_reaction_latency_ms_avg: f32,
    pub steady_state_rmse_deg: f32,
    pub time_on_target_pct: f32,
    /// 单次连续在靶（不脱靶）的最长持续时间（ms；旧 JSON 缺省为 0.0）
    #[serde(default)]
    pub max_on_target_streak_ms: f32,
    /// 按目标瞬时运动方向划分的八方向跟枪动力学统计（旧 JSON 缺失时反序列化为 `None`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directional_8way: Option<TrackingDirectional8Way>,
    /// 目标保持同向稳定移动的有效观测时长（秒）；作为额外反向与中心穿越的统计分母。
    #[serde(default)]
    pub steady_tracking_sec: f32,
    /// 目标未变向的稳定移动期间，准星主动反向且使误差变大、随后又拉回原方向的次数。
    #[serde(default)]
    pub unprompted_reversal_count: u32,
    /// 稳定期额外反向伴随的累计脱靶/重新追赶时长（毫秒）。
    #[serde(default)]
    pub unprompted_reversal_off_target_ms: f32,
    /// 代表性额外反向事件发生时刻（相对本局首帧毫秒，最多保留 5 个用于回放核对）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unprompted_reversal_timestamps_ms: Vec<f32>,
    /// 目标稳定移动期间，准星沿目标运动方向反复穿越靶心的次数（含 ±0.25R 滞回防抖）。
    #[serde(default)]
    pub steady_center_crossings: u32,
    /// 实际纳入垂向偏移的有效观测秒数；排除 3R 之外的样本。
    #[serde(default)]
    pub cross_track_observed_sec: f32,
    /// 目标稳定移动期间，垂直于目标运动方向的均方根偏移（单位：归一化靶半径 R）。
    #[serde(default)]
    pub cross_track_rmse_r: f32,
    /// 已知首次滑出方位且完成稳定回靶的次数，作为二次过冲诊断分母。
    #[serde(default)]
    pub directional_reacquisition_count: u32,
    /// 脱靶追回并确认回靶后，350ms 内从另一侧再次滑出目标的二次过冲次数。
    #[serde(default)]
    pub recovery_overshoot_count: u32,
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
    /// 整局准心平均移动角速度（°/s，基于 500Hz 5 点 Savitzky-Golay 平滑标量角速度序列；旧 JSON 缺省为 0.0）
    #[serde(default)]
    pub avg_angular_velocity_deg_s: f32,
    /// 整局准心最高移动角速度（°/s，基于 500Hz 5 点 Savitzky-Golay 平滑标量角速度峰值；旧 JSON 缺省为 0.0）
    #[serde(default)]
    pub max_angular_velocity_deg_s: f32,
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub miss_timing_kind: String,
    /// 开火帧的标量角速度（度／秒）。
    #[serde(default)]
    pub shot_angular_speed_deg_s: f32,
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
    /// 本局回放侧车文件名（相对主报告同目录，如 `SmoothBot_1795372990.replay.json`）；
    /// 缺失表示该局没有回放数据（离线回填、旧版本会话或采集时回放被禁用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_file: Option<String>,
    /// 多局合并时已按各局证据判定光束口径，禁止再用跨局计数猜测；不写入单局 JSON。
    #[serde(default, skip)]
    pub beam_mode_resolved: bool,
}

// ============================================================================
// 2D/3D 双模回放侧车文件（任务包 G）
// ============================================================================

/// 回放侧车文件格式版本（独立于主报告 `schema_version = "1.0.0"`）
pub const REPLAY_SCHEMA_VERSION: &str = "1.0.0";

/// 本地稀疏高频计数流 Schema 版本号。消费端发现未知高版本时 fail-closed 回退 P0。
pub const COUNT_TIMELINE_SCHEMA_VERSION: u16 = 1;

/// 单条紧凑稀疏计数采样点标志位（bitflags 风格，序列化为 u8）。
pub mod count_sample_flags {
    /// 本点由真实 `LiveRead` 计数变化触发
    pub const COUNTER_CHANGE: u8 = 1 << 0;
    /// 本点为周期性存活心跳（每 1000ms 至少 1 点，用以证实长停火非采集卡死）
    pub const HEARTBEAT: u8 = 1 << 1;
    /// 本点紧跟在 `HeldFallback` (<250ms) 恢复后的首个 `LiveRead`
    pub const AFTER_HELD: u8 = 1 << 2;
    /// 本点为连续段起点（含开局首帧、切枪重置后首帧、Gap 恢复首帧）
    pub const SEGMENT_START: u8 = 1 << 3;
    /// 本点为连续段终点
    pub const SEGMENT_END: u8 = 1 << 4;
}

/// 紧凑元组序列化 `[t_ms, fired_total, hit_total, flags]`，省去 JSON 键名开销。
///
/// 语义约定：
/// - `t_ms`: 相对本局 `effective_frames[0]` 的毫秒时间（已归零）。
/// - `fired_total` / `hit_total`: 该段内**不含开局盲窗基线**的相对累计计数（单调不减）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountDeltaTuple(pub u32, pub u32, pub u32, pub u8);

/// 开局盲窗基线（仅记录总量与首个实读边界，绝不捏造盲窗内时间分布）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalOpeningBaseline {
    /// 经官方总账上界裁剪后的开局盲窗开火总量（0 表示无盲窗）
    #[serde(default)]
    pub fired: u32,
    /// 经官方总账上界裁剪后的开局盲窗命中总量（<= fired）
    #[serde(default)]
    pub hit: u32,
    /// 首个 `LiveRead` 观测帧的毫秒时间戳；局部曲线左边界硬钳制 >= `first_live_ms`
    #[serde(default)]
    pub first_live_ms: u32,
}

/// 单个连续采集段（切枪 / 计数器重置 / 真实断档时开启新段，不泄露原始内存地址）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalCountSegment {
    pub segment_id: u16,
    pub start_ms: u32,
    pub end_ms: u32,
    /// 此前已完成连续段的累计开火增量（**严格不含 `opening_baseline`**，
    /// 基线仅在累计命中率展示层从 `first_live_ms` 起加一次）。
    #[serde(default)]
    pub base_fired: u32,
    /// 此前已完成连续段的累计命中增量（**严格不含 `opening_baseline`**）。
    #[serde(default)]
    pub base_hit: u32,
    /// 稀疏变化点 + 1s 心跳锚点（按 `t_ms` 严格非降序）
    #[serde(default)]
    pub samples: Vec<CountDeltaTuple>,
}

/// 供 GUI 对钟核验的轻量元信息（不依赖回放截断后的事件数组）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalClockEvidence {
    /// 对局起始 UTC 毫秒（用于身份防错配）
    #[serde(default)]
    pub session_start_utc_ms: i64,
    /// `trim_frames_to_actual_round` 裁去的头部毫秒数（诊断与防偏移校验用）
    #[serde(default)]
    pub trim_head_ms: u32,
    /// 完整未截断的本地击杀时间戳（ms），供 Tier 1 击杀对钟（不走 1200 条上限）
    #[serde(default)]
    pub kill_timestamps_ms: Vec<u32>,
    /// 本局本地采集端总计开火（`= opening_baseline.fired + Σ段增量`）
    #[serde(default)]
    pub total_fired: u32,
    /// 本局本地采集端总计命中（`= opening_baseline.hit + Σ段增量`）
    #[serde(default)]
    pub total_hit: u32,
    /// 采集期观测到的最大单帧 dt（ms），用于识别严重采样卡顿
    #[serde(default)]
    pub max_frame_dt_ms: u16,
}

/// P2 核心侧车结构：挂载于 `SessionReplayData.count_timeline`。
/// 不受 `MAX_REPLAY_FRAMES`（160s）或 `MAX_REPLAY_EVENTS`（1200）截断策略影响。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalCountTimeline {
    #[serde(default)]
    pub schema_version: u16,
    /// 采集源标称采样率（当前 500 Hz）
    #[serde(default)]
    pub source_hz: u16,
    /// 完整裁剪后帧窗物理时长（ms，不受回放 160s 帧上限截断）
    #[serde(default)]
    pub duration_ms: u32,
    #[serde(default)]
    pub is_beam_tracking: bool,
    #[serde(default)]
    pub opening_baseline: LocalOpeningBaseline,
    #[serde(default)]
    pub clock: LocalClockEvidence,
    #[serde(default)]
    pub segments: Vec<LocalCountSegment>,
    /// 瞬时读失败缓存保持区间 `[last_live_ms, next_live_ms]`（< 250ms，不视为停火）
    #[serde(default)]
    pub held_spans: Vec<[u32; 2]>,
    /// 真实采集断档或 `Invalid` 区间 `[start_ms, end_ms]`（必须 fail-closed 断线）
    #[serde(default)]
    pub invalid_spans: Vec<[u32; 2]>,
}

/// 本地观测到的累计分，允许扣分。时间相对完整对局，非截短回放。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct LocalScorePoint {
    #[serde(default)]
    pub t_ms: u32,
    #[serde(default)]
    pub score: f64,
    #[serde(default)]
    pub flags: u8,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocalScoreSegment {
    #[serde(default)]
    pub start_ms: u32,
    #[serde(default)]
    pub end_ms: u32,
    #[serde(default)]
    pub points: Vec<LocalScorePoint>,
}

/// 仅供本地绘制。来源、时钟和分数必须由消费方重新核验。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocalScorePreview {
    #[serde(default)]
    pub schema_version: u16,
    #[serde(default)]
    pub source_kind: u8,
    #[serde(default)]
    pub session_start_utc_ms: i64,
    #[serde(default)]
    pub scenario_hash: String,
    #[serde(default)]
    pub duration_ms: u32,
    #[serde(default)]
    pub nominal_source_hz: u16,
    #[serde(default)]
    pub trim_head_ms: u32,
    #[serde(default)]
    pub opening_score: Option<f64>,
    #[serde(default)]
    pub final_observed_score: Option<f64>,
    #[serde(default)]
    pub segments: Vec<LocalScoreSegment>,
    #[serde(default)]
    pub invalid_spans: Vec<[u32; 2]>,
}

/// Offline view of the same flat replay JSON. The recorder and the coach
/// exporter continue to use only the objective SessionReplayData fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocalReplaySidecar {
    #[serde(default, flatten)]
    pub replay: SessionReplayData,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "read_score_preview")]
    pub local_score_preview: Option<LocalScorePreview>,
}

// An unknown layout must not invalidate the rest of the replay. Don't let
// serde defaults turn absent observations into genuine zero scores.
fn read_score_preview<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<LocalScorePreview>, D::Error> {
    let raw = serde_json::Value::deserialize(d)?;
    let valid = raw["schema_version"] == 1
        && raw.get("trim_head_ms").is_some()
        && raw["segments"].as_array().is_some_and(|segments| segments.iter().all(|s| {
            s.get("start_ms").is_some() && s.get("end_ms").is_some()
                && s["points"].as_array().is_some_and(|points| points.iter().all(|p| {
                    p.get("t_ms").is_some() && p.get("score").is_some()
                }))
        }));
    Ok(if valid { serde_json::from_value(raw).ok() } else { None })
}

/// 目标碰撞体几何类型编码（与 `src/collector/memory_sampler.rs` 的 `CurrentBody` 判别一致）
pub mod replay_collider_kind {
    /// 球体（`SphereBody`）
    pub const SPHERE: u8 = 0;
    /// 胶囊体 / 柱体（`CapsuleBody` / `CylBody`）
    pub const CAPSULE: u8 = 1;
    /// 盒体（`BoxBody` / `CubeBody`）
    pub const BOX: u8 = 2;
}

/// 回放侧车文件顶层结构（`<session_stem>.replay.json`，与主报告同目录）。
///
/// 设计目标：60 秒单局在 **不引入二进制序列化依赖** 的前提下控制在 150–280 KB。
/// 采用「定点量化 + 扁平数组 + 锚点增量」三重压缩：
/// 1. 帧体用元组序列化成 JSON 数组，不重复字段名；
/// 2. 目标几何只存一次（[`ReplayTargetMeta`]），帧内只存相对锚点位移；
/// 3. 相机位置按「变化关键帧」稀疏存储（[`cam_keys`](Self::cam_keys)），
///    静止场景（KovaaK's 绝大多数场景玩家不位移）几乎零成本。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionReplayData {
    /// 截短回放相对主报告时间轴裁掉的前缀毫秒数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_start_ms: Option<u32>,
    /// 固定为 [`REPLAY_SCHEMA_VERSION`]
    pub replay_version: String,
    pub scenario_name: String,
    /// 本局起始墙钟时间（Unix epoch 毫秒）
    pub session_start_utc_ms: i64,
    /// 本局回放覆盖时长（毫秒，等于帧序列 `dt_ms` 累加值；不另取原始末帧时间，
    /// 以免 125 Hz 抽取的尾部截尾让时间轴与帧序列错位）
    pub duration_ms: u32,
    /// 基础采样间隔（默认 8 ms，对应 125 Hz）
    pub base_interval_ms: u16,
    /// 相机世界坐标锚点（cm）：本局首帧相机位置，帧内相机位移以此为原点
    pub cam_origin_cm: [i32; 3],
    /// 相机位置变化关键帧 `(t_offset_ms, [x_cm, y_cm, z_cm])`；
    /// 仅在相机位移超过 2 cm 时追加，首项恒为 `(0, cam_origin_cm)`。
    pub cam_keys: Vec<(u32, [i32; 3])>,
    /// 本局登记过的目标几何字典（按 `target_uid` 索引，避免每帧重复存半径与类型）
    pub target_catalog: Vec<ReplayTargetMeta>,
    /// 125 Hz 时间序列快照帧
    pub frames: Vec<ReplayFrameTuple>,
    /// 离散射击与击杀事件流（精确到 500 Hz 原始帧毫秒时间戳）
    pub events: Vec<ReplayCombatEvent>,
    /// 是否因 `MAX_REPLAY_FRAMES` 上限丢弃了更早的帧（>160s 超长局降级标记；
    /// 旧侧车缺省为 false）。为 true 时 GUI 必须提示“仅展示最近一段”。
    #[serde(default)]
    pub is_truncated_window: bool,
    /// 可选：从 `.sce` 场景或地图提取的 3D 场景几何包围盒（墙体/平台/障碍块，单位 cm）；
    /// 为空时 GUI 自动基于目标锚点与相机位置外推标准 KovaaK's 靶室网格。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub map_boxes: Vec<ReplayMapBox>,
    /// P2：未截断的稀疏高频本地计数流（独立于 `frames` / `events` 截断上限）。
    /// 旧侧车缺省为 `None`，消费端自动回退 P0 官方 `.perf`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count_timeline: Option<LocalCountTimeline>,
}

impl Default for SessionReplayData {
    fn default() -> Self {
        Self {
            source_start_ms: None,
            replay_version: REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: String::new(),
            session_start_utc_ms: 0,
            duration_ms: 0,
            base_interval_ms: 8,
            cam_origin_cm: [0; 3],
            cam_keys: Vec::new(),
            target_catalog: Vec::new(),
            frames: Vec::new(),
            events: Vec::new(),
            is_truncated_window: false,
            map_boxes: Vec::new(),
            count_timeline: None,
        }
    }
}

/// 3D 回放场景中的静态轴对齐几何块（墙壁 / 地面平台 / 掩体柱，单位：cm）
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct ReplayMapBox {
    /// 最小世界坐标 `[min_x, min_y, min_z]` (cm)
    pub min_cm: [i32; 3],
    /// 最大世界坐标 `[max_x, max_y, max_z]` (cm)
    pub max_cm: [i32; 3],
    /// 材质语义分类：`0 = Wall（墙体）`, `1 = Floor（地面/平台）`, `2 = Ceiling（天花板）`, `3 = Obstacle（掩体块）`
    #[serde(default)]
    pub surface_kind: u8,
}

/// 目标碰撞体静态元数据（每个唯一 Target Actor 仅存一条）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayTargetMeta {
    pub target_uid: u16,
    /// 0 = Sphere, 1 = Capsule, 2 = Box (CubeBody)
    pub collider_kind: u8,
    /// 碰撞体水平半径或 Box X/Y 半宽（cm）
    pub radius_cm: f32,
    /// Capsule 半高或 Box Z 半高（cm）
    pub half_height_cm: f32,
    /// 首次登记时的世界坐标（cm）。帧内仅存相对该锚点的整数厘米位移，
    /// 重建公式：`world_pos = anchor_pos_cm + frame_delta_cm`。
    pub anchor_pos_cm: [i32; 3],
}

/// 单帧紧凑元组，JSON 序列化为扁平数组：
/// `[dt_ms, pitch_cd, yaw_cd, primary_uid, alive_uids, moved_deltas]`
///
/// - `dt_ms` 为**相对上一记录帧的毫秒增量**（首帧为距本局起点的偏移），
///   消费端累加即可还原绝对时间戳。相比每帧写 5 位绝对毫秒，60 秒可省约 30 KB；
/// - `alive_uids` 为空数组表示「沿用上一帧存活集合」，仅在存活集合变化时写入，
///   静止多靶场景（如 `1wall 6targets`）可省掉每帧重复的 6 个 uid；
/// - `moved_deltas` 只收录相对 [`ReplayTargetMeta::anchor_pos_cm`] 位移超过 1 cm 的目标，
///   静态靶标完全不占帧空间。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReplayFrameTuple(
    /// 距上一记录帧的毫秒增量（首帧为距本局起点偏移）；累加还原绝对 `t_offset_ms`
    pub u16,
    /// 相机 Pitch 角度 × 100（单位 0.01 度，范围 -9000 ..= 9000）
    pub i16,
    /// 相机 Yaw 角度 × 100（单位 0.01 度，范围 -18000 ..= 18000）
    pub i16,
    /// 当前距离准星夹角最小的主目标 UID（用于 2D 靶面视角锁定，无目标时为 0）
    pub u16,
    /// 当前帧存活目标 UID 集合；空数组 = 沿用上一帧（帧间存活集合未变化）
    pub Vec<u16>,
    /// 当前帧相对锚点位移 `(target_uid, dx_cm, dy_cm, dz_cm)`；
    /// **零阶保持**：只在该目标相对上一次上报位置变化 >2cm 时出现，未出现则沿用上一帧位移。
    pub Vec<(u16, i16, i16, i16)>,
);

impl ReplayFrameTuple {
    /// 距上一记录帧的毫秒增量（首帧为距本局起点偏移）
    #[inline]
    pub fn dt_ms(&self) -> u16 {
        self.0
    }
    #[inline]
    pub fn pitch_deg(&self) -> f32 {
        self.1 as f32 * 0.01
    }
    #[inline]
    pub fn yaw_deg(&self) -> f32 {
        self.2 as f32 * 0.01
    }
    #[inline]
    pub fn primary_uid(&self) -> u16 {
        self.3
    }
    #[inline]
    pub fn alive_uids(&self) -> &[u16] {
        &self.4
    }
    #[inline]
    pub fn moved_deltas(&self) -> &[(u16, i16, i16, i16)] {
        &self.5
    }
}

/// 离散开火 / 命中 / 击杀事件
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct ReplayCombatEvent {
    pub t_offset_ms: u32,
    /// 0 = Miss (Fired without Hit), 1 = Hit, 2 = Kill
    pub event_kind: u8,
    /// 关联的主目标 UID
    pub target_uid: u16,
    /// 事件发生瞬间准星在主目标切平面上的水平偏移（mm，i16 毫米级）
    pub plane_du_mm: i16,
    /// 事件发生瞬间准星在主目标切平面上的垂直偏移（mm，i16 毫米级）
    pub plane_dv_mm: i16,
    /// 事件发生瞬间的相机 Pitch（0.01 度）
    pub pitch_centi_deg: i16,
    /// 事件发生瞬间的相机 Yaw（0.01 度）
    pub yaw_centi_deg: i16,
}
