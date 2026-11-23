use serde::{Deserialize, Serialize};

pub const MAX_TRACKED_BOTS: usize = 16;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccuracyHeatmap {
    pub coordinate_system: String,
    pub hit_centroid: UvPoint,
    pub miss_centroid: UvPoint,
    pub spread_std: SpreadStd,
    pub quadrant_distribution_pct: QuadrantDistributionPct,
    pub radial_zone_pct: RadialZonePct,
    pub miss_direction_rose_deg: MissDirectionRoseDeg,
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrackingAnalysis {
    pub applicable: bool,
    pub velocity_gain_mean: f32,
    pub velocity_gain_p25_p75: Option<[f32; 2]>,
    pub reversal_reaction_latency_ms_avg: f32,
    pub steady_state_rmse_deg: f32,
    pub time_on_target_pct: f32,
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
