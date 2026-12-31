use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{compute_replay_shape_r_norm, AiReplayDetailTier};
use crate::gui::data::{
    has_tracking_gain, is_backfill_coordinate_system, kpi_metric_mode, KpiMetricMode,
    SessionSummaryEntry,
};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::replay_math::{
    angular_speed_deg_s, collider_half_extent_cm, project_ray_to_target_plane, ReplaySequence,
};
use crate::gui::settings::ai_coach_dir_for_save_dir;
use crate::types::{AiCoachSessionReport, SessionReplayData, TrackingDirectionalSectorStats};

/// 获取网页端 AI 导出文件根目录：`<save_dir>/AI Coach/web_exports`
pub fn web_ai_exports_dir_for_save_dir(save_dir: &Path) -> PathBuf {
    ai_coach_dir_for_save_dir(save_dir).join("web_exports")
}

/// 构建面向网页端 AI 的客观教练引导提示词（严禁引入任何应用内主观评分概念）
pub(super) fn web_ai_coach_prompt_text(lang: UiLang) -> &'static str {
    match lang {
        UiLang::Zh => concat!(
            "请担任我的 KovaaK's 练枪教练，严格只依据下方导出文件中的客观遥测指标与官方成绩分析（缺数据直说看不出来，严禁编造数值）。\n",
            "分析规则：\n",
            "1. 跟靶分析适用时看在靶率、速度增益、折返延迟、稳态 RMSE 与平滑度。增益是同向角速度比，不能判断超前或滞后。增益为 0 且无四分位、折返延迟为 0 均表示缺少样本。光束局不看点击指标；光束转火看停火迟滞与平滑度，不把 0 击杀 TTK 当作缺陷。\n",
            "2. 非光束点击、动态点射或转火，即使有跟靶段，仍应分析反应时间四段漏斗（TTFM / 主拉枪 / 微调 / 扳机确认）、首落点一步到位率/过冲率/不足率、点击前 12ms 牵拉方向与幅度、路径效率与五环/四象限落点重心。\n",
            "3. 坐标系与字段口径防护：若 `coordinate_system = backfilled_rawinput_only_no_3d_target_pos`，说明无 3D 靶点坐标，请勿解读五环、四象限或质心；`raw_input_rate_hz = 0` 仅表示 RawInput 静止或未计数，连续光束跟靶局中 `shot_events` 为空属正常协议口径，均不代表数据损坏。\n",
            "4. 内部分析保持严谨（区分直接观测、关联、机制假设与因果，连续帧非独立实验，不臆断未测心理或肌肉紧张），但面向我默认说大白话，像真人教练聊天而非论文汇报：优先讲发现了什么、意味着什么、下一局怎么练，只带少数有帮助的关键数字，不堆公式、统计术语或原始缩写，有证据的进步可主动指出；不固定格式或字数，我追问细节再展开，不自行升级深度研究。"
        ),
        UiLang::En => concat!(
            "Act as my KovaaK's aim coach. Base your analysis strictly on the objective telemetry metrics and official scores below (state clearly when data is missing; never invent numbers).\n",
            "Rules:\n",
            "1. Where tracking applies, analyze On-Target %, Velocity Gain (speed ratio, not lag or lead), Reversal Latency, RMSE and smoothness. Zero gain without quartiles and zero reversal latency mean no sample. Ignore click fields on beams; use stop delay and smoothness for beam switching. Do not treat zero-kill TTK as a flaw.\n",
            "2. On non-beam clicks or switches, even with tracking segments, analyze the 4-stage reaction funnel (TTFM / Primary Flick / Micro-Correction / Trigger Delay), initial landing (On-Target / Overshoot / Undershoot), pre-click 12ms pull drift & direction, path efficiency, and 5-ring / quadrant / centroid distributions.\n",
            "3. Coordinate & field guard: if `coordinate_system = backfilled_rawinput_only_no_3d_target_pos`, ignore 3D rings, quadrants, and centroids; `raw_input_rate_hz = 0` only means RawInput was idle/uncounted, and empty `shot_events` on continuous beam runs is expected by schema (not file corruption).\n",
            "4. Keep your analysis rigorous (distinguish observation, association, hypothesis, and causality; consecutive frames are not independent trials; do not infer unmeasured psychology or muscle tension), but talk to me in plain language like a real coach, not a research paper: lead with what you found, what it means, and what to practice next; share only numbers that help understanding or practice and avoid dumping formulas, statistical jargon, or raw abbreviations; note supported progress. Do not force a fixed template or length; expand technical details only if asked, and do not escalate to deep research on your own."
        ),
    }
}

/// 递归清洗 JSON Value 中可能存在的应用内主观评分/评级字段，确保导给任何外部 AI 的数据保持 100% 客观
pub(super) fn strip_subjective_fields_from_json_value(val: &mut Value) {
    const FORBIDDEN_KEYS: [&str; 33] = [
        "overall_score",
        "overall_grade",
        "rating",
        "rating_v2",
        "ability_scores",
        "ability_confidence",
        "ability_estimate",
        "effective_days",
        "ci95",
        "tension_index",
        "segment_tension",
        "hand_tension",
        "sweet_spot",
        "optimal_cm",
        "optimal_cm_per_360",
        "recommended_band_cm",
        "kinematic_loss",
        "pivot_fault_detected",
        "quad_a",
        "quad_b",
        "quad_c",
        "sens_recommendation",
        "score_preview",
        "local_score_preview",
        "score_items",
        "coach_feedback",
        "recommended_sens",
        "next_session_goal",
        "local_insights",
        "in_app_score",
        "评分",
        "甜点",
        "推荐",
    ];
    match val {
        Value::Object(map) => {
            for k in FORBIDDEN_KEYS {
                map.remove(k);
            }
            for child in map.values_mut() {
                strip_subjective_fields_from_json_value(child);
            }
        }
        Value::Array(arr) => {
            for child in arr.iter_mut() {
                strip_subjective_fields_from_json_value(child);
            }
        }
        _ => {}
    }
}

/// 生成单局的统一客观事实行，供 Markdown / TXT / CSV 复用同一数据源（杜绝重复逻辑）
pub(super) struct ObjectiveSessionRow {
    entry_index: usize,
    scenario_name: String,
    timestamp: String,
    category_label: String,
    mode_tag: String,
    coordinate_system: String,
    is_backfill: bool,
    tracking_applicable: bool,
    pub(super) mode: KpiMetricMode,
    duration_sec: f64,
    fov_horizontal: f32,
    dpi: Option<u32>,
    horizontal_sens: Option<f32>,
    sens_scale: String,
    cm_per_360: Option<f32>,
    official_score: f32,
    accuracy_pct: f32,
    shots_hit: u32,
    shots_fired: u32,
    kills_total: u32,
    avg_ttk_ms: f32,
    p90_ttk_ms: f32,
    on_target_pct: f32,
    velocity_gain_mean: Option<f32>,
    velocity_gain_p25_p75: Option<[f32; 2]>,
    reversal_latency_ms: Option<f32>,
    steady_rmse_deg: f32,
    weakest_8way_summary: String,
    on_target_initial_pct: f32,
    overshoot_pct: f32,
    undershoot_pct: f32,
    avg_overshoot_deg: f32,
    avg_micro_corr_ms: f32,
    ttfm_ms: f32,
    total_ttfs_ms: f32,
    path_eff_ratio: f32,
    overkill_stop_delay_ms: f32,
    ldlj: f32,
    velocity_cv: f32,
    tremor_8_25hz: f32,
    pre_click_drift_norm: f32,
    pre_click_dir: String,
    hit_centroid_u: f32,
    hit_centroid_v: f32,
    miss_centroid_u: f32,
    miss_centroid_v: f32,
    bullseye_pct: f32,
    far_miss_pct: f32,
    quad_tl: f32,
    quad_tr: f32,
    quad_bl: f32,
    quad_br: f32,
    fatigue_summary: String,
    source_file: String,
}

pub(super) fn find_weakest_tracking_sector(report: &AiCoachSessionReport) -> String {
    let Some(ref d8) = report.tracking_analysis.directional_8way else {
        return String::new();
    };
    let sectors: [(&str, TrackingDirectionalSectorStats); 8] = [
        ("E", d8.e),
        ("NE", d8.ne),
        ("N", d8.n),
        ("NW", d8.nw),
        ("W", d8.w),
        ("SW", d8.sw),
        ("S", d8.s),
        ("SE", d8.se),
    ];
    let mut valid = sectors.iter().filter(|(_, s)| s.sample_frames >= 20);
    let weakest = valid
        .clone()
        .min_by(|a, b| a.1.time_on_target_pct.total_cmp(&b.1.time_on_target_pct));
    // 只有一个有效方向，或所有方向相同，都不存在可比较的薄弱方向。
    let Some((name, s)) = weakest else {
        return String::new();
    };
    if !valid.any(|(_, other)| other.time_on_target_pct > s.time_on_target_pct) {
        return String::new();
    }
    let gain = if crate::gui::data::has_sector_gain(s) {
        format!(", Gain {:.2}x", s.velocity_gain_mean)
    } else {
        String::new()
    };
    format!(
        "{} (On-Target {:.1}%{}, RMSE {:.2}°)",
        name, s.time_on_target_pct, gain, s.rmse_deg
    )
}

pub(super) fn build_objective_row(
    idx: usize,
    entry: &SessionSummaryEntry,
    report_opt: Option<&AiCoachSessionReport>,
    lang: UiLang,
) -> ObjectiveSessionRow {
    if let Some(r) = report_opt {
        let mode = kpi_metric_mode(r);
        let tracking_app = r.tracking_analysis.applicable;
        let is_backfill = is_backfill_coordinate_system(&r.accuracy_heatmap.coordinate_system);
        let mode_tag = match mode {
            KpiMetricMode::BeamTracking => tr(lang, "连续光束跟靶", "Continuous Beam Tracking"),
            KpiMetricMode::BeamSwitching => tr(lang, "光束转火", "Beam Switching"),
            KpiMetricMode::Click if tracking_app => tr(lang, "点击与跟靶", "Clicking with Tracking"),
            KpiMetricMode::Click => tr(lang, "点击 / 甩枪 / 转火", "Clicking / Flick / Switching"),
        }.to_string();
        let ic = &r.session_meta.integrity_check;
        let sens = r.session_meta.sensitivity.as_ref();
        let rz = &r.accuracy_heatmap.radial_zone_pct;
        let q = &r.accuracy_heatmap.quadrant_distribution_pct;
        let seg_strs: Vec<String> = r
            .intra_run_fatigue_segments
            .iter()
            .map(|seg| {
                format!(
                    "[{:.0}-{:.0}s: Acc {:.1}%, LDLJ {:.2}]",
                    seg.window_sec[0], seg.window_sec[1], seg.acc_pct, seg.ldlj
                )
            })
            .collect();
        ObjectiveSessionRow {
            entry_index: idx + 1,
            scenario_name: if r.session_meta.scenario_name.is_empty() {
                entry.scenario_name.clone()
            } else {
                r.session_meta.scenario_name.clone()
            },
            timestamp: if r.session_meta.timestamp_utc.is_empty() {
                entry.date_label.clone()
            } else {
                format!("{} ({})", entry.date_label, r.session_meta.timestamp_utc)
            },
            category_label: entry.category.label_i18n(lang).to_string(),
            mode_tag,
            coordinate_system: r.accuracy_heatmap.coordinate_system.clone(),
            is_backfill,
            tracking_applicable: tracking_app,
            mode,
            duration_sec: if r.session_meta.duration_sec > 0.0 {
                r.session_meta.duration_sec
            } else {
                entry.duration_sec
            },
            fov_horizontal: r.session_meta.fov_horizontal,
            dpi: sens.map(|s| s.dpi),
            horizontal_sens: sens.map(|s| s.horizontal_sens),
            sens_scale: sens.map(|s| s.sens_scale.clone()).unwrap_or_default(),
            cm_per_360: sens.map(|s| s.cm_per_360).or(entry.cm_per_360),
            official_score: if ic.official_score > 0.0 {
                ic.official_score
            } else {
                entry.official_score
            },
            accuracy_pct: r.overall_summary.accuracy_pct,
            shots_hit: ic.official_shots_hit.max(ic.telemetry_shots_hit),
            shots_fired: ic.official_shots_fired.max(ic.telemetry_shots_fired),
            kills_total: r.overall_summary.kills_total,
            avg_ttk_ms: r.overall_summary.avg_ttk_ms,
            p90_ttk_ms: r.overall_summary.p90_ttk_ms,
            on_target_pct: r.tracking_analysis.time_on_target_pct,
            velocity_gain_mean: has_tracking_gain(&r.tracking_analysis)
                .then_some(r.tracking_analysis.velocity_gain_mean),
            velocity_gain_p25_p75: r.tracking_analysis.velocity_gain_p25_p75,
            reversal_latency_ms: (tracking_app && r.tracking_analysis.reversal_reaction_latency_ms_avg > 0.0)
                .then_some(r.tracking_analysis.reversal_reaction_latency_ms_avg),
            steady_rmse_deg: r.tracking_analysis.steady_state_rmse_deg,
            weakest_8way_summary: if tracking_app {
                find_weakest_tracking_sector(r)
            } else {
                String::new()
            },
            on_target_initial_pct: r
                .flick_kinetics
                .initial_landing_classification_pct
                .on_target_initial,
            overshoot_pct: r.flick_kinetics.initial_landing_classification_pct.overshoot,
            undershoot_pct: r.flick_kinetics.initial_landing_classification_pct.undershoot,
            avg_overshoot_deg: r.flick_kinetics.avg_overshoot_magnitude_deg,
            avg_micro_corr_ms: r.flick_kinetics.avg_micro_correction_duration_ms,
            ttfm_ms: r.reaction_time_funnel_ms.ttfm_visual_confirmation_avg,
            total_ttfs_ms: r.reaction_time_funnel_ms.total_ttfs_avg,
            path_eff_ratio: r.target_switching.avg_path_efficiency_ratio,
            overkill_stop_delay_ms: r.target_switching.avg_overkill_stop_delay_ms,
            ldlj: r.smoothness_and_mechanics.log_dimensionless_jerk_avg,
            velocity_cv: r.smoothness_and_mechanics.velocity_cv_steady,
            tremor_8_25hz: r
                .smoothness_and_mechanics
                .high_freq_tremor_8_25hz_power_ratio,
            pre_click_drift_norm: r
                .smoothness_and_mechanics
                .click_disturbance
                .avg_pre_click_12ms_drift_norm,
            pre_click_dir: r
                .smoothness_and_mechanics
                .click_disturbance
                .dominant_pull_direction
                .clone(),
            hit_centroid_u: r.accuracy_heatmap.hit_centroid.u,
            hit_centroid_v: r.accuracy_heatmap.hit_centroid.v,
            miss_centroid_u: r.accuracy_heatmap.miss_centroid.u,
            miss_centroid_v: r.accuracy_heatmap.miss_centroid.v,
            bullseye_pct: rz.bullseye_0_to_0_33,
            far_miss_pct: rz.far_miss_gt_1_5,
            quad_tl: q.top_left,
            quad_tr: q.top_right,
            quad_bl: q.bottom_left,
            quad_br: q.bottom_right,
            fatigue_summary: seg_strs.join(" -> "),
            source_file: entry.file_name.clone(),
        }
    } else {
        ObjectiveSessionRow {
            entry_index: idx + 1,
            scenario_name: entry.scenario_name.clone(),
            timestamp: entry.date_label.clone(),
            category_label: entry.category.label_i18n(lang).to_string(),
            mode_tag: entry.category.label_i18n(lang).to_string(),
            coordinate_system: entry.coordinate_system.clone(),
            is_backfill: entry.is_backfill,
            tracking_applicable: false,
            mode: KpiMetricMode::Click,
            duration_sec: entry.duration_sec,
            fov_horizontal: 0.0,
            dpi: None,
            horizontal_sens: None,
            sens_scale: String::new(),
            cm_per_360: entry.cm_per_360,
            official_score: entry.official_score,
            accuracy_pct: entry.accuracy_pct,
            shots_hit: 0,
            shots_fired: 0,
            kills_total: entry.kills_total,
            avg_ttk_ms: entry.avg_ttk_ms,
            p90_ttk_ms: 0.0,
            on_target_pct: 0.0,
            velocity_gain_mean: None,
            velocity_gain_p25_p75: None,
            reversal_latency_ms: None,
            steady_rmse_deg: 0.0,
            weakest_8way_summary: String::new(),
            on_target_initial_pct: entry.on_target_initial_pct,
            overshoot_pct: entry.overshoot_pct,
            undershoot_pct: 0.0,
            avg_overshoot_deg: 0.0,
            avg_micro_corr_ms: 0.0,
            ttfm_ms: 0.0,
            total_ttfs_ms: 0.0,
            path_eff_ratio: entry.path_eff_pct / 100.0,
            overkill_stop_delay_ms: 0.0,
            ldlj: entry.ldlj,
            velocity_cv: 0.0,
            tremor_8_25hz: 0.0,
            pre_click_drift_norm: 0.0,
            pre_click_dir: String::new(),
            hit_centroid_u: 0.0,
            hit_centroid_v: 0.0,
            miss_centroid_u: 0.0,
            miss_centroid_v: 0.0,
            bullseye_pct: 0.0,
            far_miss_pct: 0.0,
            quad_tl: 0.0,
            quad_tr: 0.0,
            quad_bl: 0.0,
            quad_br: 0.0,
            fatigue_summary: String::new(),
            source_file: entry.file_name.clone(),
        }
    }
}

/// 生成紧凑 CSV 表头化的逐发开火明细（相比原始 JSON 缩进对象数组节省 ~87.7% Token，且保留全部 16 个物理维度）
pub(super) fn format_compact_shot_events_block(report: &AiCoachSessionReport, lang: UiLang) -> String {
    if report.shot_events.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(report.shot_events.len().min(4096) * 68 + 256);
    let _ = writeln!(
        out,
        "- {} ({} {}):",
        tr(
            lang,
            "逐发开火紧凑明细表 (CSV 紧凑编码，省 87% Token 且完整保留全部物理维度)",
            "Compact Shot-by-Shot Table (CSV-encoded, full 16 biomechanics columns)"
        ),
        report.shot_events.len(),
        tr(lang, "发", "shots")
    );
    out.push_str("```csv
");
    out.push_str("id,t_s,hit,u_r,v_r,r_norm,ang_deg,dir,ttfm_ms,flick_ms,micro_ms,trig_ms,land,ratio,eff,drift_r
");
    for s in &report.shot_events {
        let land_code = match s.landing_type.as_str() {
            "OVERSHOOT" => "OVER",
            "UNDERSHOOT" => "UNDER",
            "ON_TARGET" => "ON",
            other => other,
        };
        let _ = writeln!(
            out,
            "{},{:.2},{},{:+.2},{:+.2},{:.2},{:.1},{},{:.0},{:.0},{:.0},{:.0},{},{:.2},{:.2},{:.3}",
            s.shot_id,
            s.t_ms * 1e-3,
            if s.is_hit { 1 } else { 0 },
            s.u_norm,
            s.v_norm,
            s.r_norm,
            s.flick_angle_deg,
            csv_escape(&inline_text(&s.direction_sector)),
            s.ttfm_ms,
            s.primary_flick_ms,
            s.micro_corr_ms,
            s.trigger_delay_ms,
            csv_escape(&inline_text(land_code)),
            s.landing_ratio,
            s.path_eff,
            s.pre_click_drift_norm
        );
    }
    out.push_str("```
");
    out
}

/// 从 125Hz `.replay.json` 重建序列中提取 AI 教练专用的高信息密度回放剧本：
/// - `Tier2KeyReplay`：输出 ① 目标几何目录、② 整局 2 秒级节奏时间轴、③ 关键失误/慢杀/最长脱靶段前 350ms 的靶面微距回放轨迹；
/// - `Tier3FullTrajectory`：在二档基础上，额外输出整局 10Hz（每 100ms）连续预投影靶面轨迹流 `(t_s, pitch, yaw, ang_spd, tgt_uid, u_r, v_r, r_norm, on_target, tgt_vel_deg_s)`。
pub(super) fn format_replay_digest_for_ai(
    seq: &ReplaySequence,
    report_opt: Option<&AiCoachSessionReport>,
    tier: AiReplayDetailTier,
    lang: UiLang,
) -> String {
    if tier == AiReplayDetailTier::Tier1Summary || !seq.is_playable() {
        return String::new();
    }
    let mut out = String::with_capacity(4096);
    let dur_s = seq.duration_ms as f32 * 1e-3;

    // 1) 场景目标几何目录摘要
    let _ = writeln!(
        out,
        "- {} (`{}` · {:.1}s · {} 帧 @{:.0}Hz · {} 个目标实体):",
        tr(
            lang,
            "2D/3D 回放侧车物理重建摘要",
            "2D/3D Replay Sidecar Reconstructed Digest"
        ),
        inline_text(&seq.scenario_name),
        dur_s,
        seq.frames.len(),
        seq.sample_rate_hz(),
        seq.catalog.len()
    );

    if seq.is_truncated_window {
        let _ = writeln!(
            out,
            "- {}",
            tr(
                lang,
                "回放已截断，仅保留对局末段。以下时间从保留片段起点算起。",
                "Truncated replay. Only the final segment is available. Times below start at the retained segment."
            )
        );
    }
    let is_beam = report_opt.is_some_and(|r| kpi_metric_mode(r) != KpiMetricMode::Click);
    // 2) 整局 2 秒级节奏时间轴（让 AI 看清整局哪几秒连杀、哪几秒断档或掉在靶率）
    let _ = writeln!(
        out,
        "- {}:",
        tr(
            lang,
            "回放节奏时间轴 (2s Window Pacing)",
            "2-Second Replay Pacing Timeline"
        )
    );
    if is_beam {
        let _ = writeln!(
            out,
            "  > {}",
            tr(
                lang,
                "说明：本局为连续光束场景，逐发事件不记录，分窗 hits/misses 标为 NA（非零命中）；权威总命中/总开火请以 session_meta.integrity_check 为准。",
                "Note: Continuous beam session — per-shot events are not recorded, so per-window hits/misses are marked NA (not zero hits); use session_meta.integrity_check for authoritative hit/fired totals."
            )
        );
    }
    out.push_str("```csv
");
    out.push_str("window_s,avg_spd_deg_s,peak_spd_deg_s,on_target_pct,kills,hits,misses
");
    let step_ms = 2_000u32;
    let mut w_start = 0u32;
    while w_start < seq.duration_ms {
        let w_end = (w_start + step_ms).min(seq.duration_ms);
        if w_end <= w_start {
            break;
        }
        let is_last_window = w_end >= seq.duration_ms;
        let mut spd_sum = 0.0f32;
        let mut spd_max = 0.0f32;
        let mut spd_cnt = 0usize;
        let mut on_tgt_cnt = 0usize;
        let mut valid_proj_cnt = 0usize;

        let mut t_probe = w_start as f32;
        let mut prev_f = seq.sample_at(t_probe);
        while t_probe <= w_end as f32 {
            if let Some(cur_f) = seq.sample_at(t_probe) {
                if let Some(ref pf) = prev_f {
                    let spd = angular_speed_deg_s(pf, &cur_f);
                    if spd.is_finite() && spd < 3_000.0 {
                        spd_sum += spd;
                        spd_max = spd_max.max(spd);
                        spd_cnt += 1;
                    }
                }
                if let Some((uid, tpos, _)) = seq.resolve_guide_target(&cur_f) {
                    if let Some(meta) = seq.target_meta(uid) {
                        let (r_cm, h_cm) = collider_half_extent_cm(meta);
                        if let Some(off) = project_ray_to_target_plane(
                            cur_f.cam_pos,
                            tpos,
                            cur_f.pitch_deg,
                            cur_f.yaw_deg,
                        ) {
                            valid_proj_cnt += 1;
                            let (_, _, rn) = compute_replay_shape_r_norm(
                                off.x,
                                off.y,
                                r_cm,
                                h_cm,
                                meta.collider_kind,
                            );
                            if rn <= 1.0 {
                                on_tgt_cnt += 1;
                            }
                        }
                    }
                }
                prev_f = Some(cur_f);
            }
            t_probe += 40.0; // 25Hz 采样统计该 2s 窗口
        }

        let mut kills = 0usize;
        let mut hits = 0usize;
        let mut misses = 0usize;
        for ev in &seq.events {
            let in_window = ev.t_offset_ms >= w_start
                && if is_last_window {
                    ev.t_offset_ms <= w_end
                } else {
                    ev.t_offset_ms < w_end
                };
            if in_window {
                match ev.event_kind {
                    0 => misses += 1,
                    1 => hits += 1,
                    2 => kills += 1,
                    _ => {}
                }
            }
        }
        let avg_spd = if spd_cnt > 0 {
            spd_sum / spd_cnt as f32
        } else {
            0.0
        };
        let on_pct_str = if valid_proj_cnt > 0 {
            format!("{:.1}%", on_tgt_cnt as f32 * 100.0 / valid_proj_cnt as f32)
        } else {
            "NA".to_string()
        };
        let (hits_str, misses_str) = if is_beam {
            ("NA".to_string(), "NA".to_string())
        } else {
            (hits.to_string(), misses.to_string())
        };
        let _ = writeln!(
            out,
            "{:.0}-{:.0}s,{:.1},{:.1},{},{},{},{}",
            w_start as f32 * 1e-3,
            w_end as f32 * 1e-3,
            avg_spd,
            spd_max,
            on_pct_str,
            kills,
            hits_str,
            misses_str
        );
        w_start += step_ms;
    }
    out.push_str("```
");

    // 3) 关键失误 / 慢杀 / 脱靶前 350ms 微距回放切片（还原准星在靶面切平面上的逼近轨迹与过冲/牵拉过程）
    let miss_events: Vec<_> = seq
        .events
        .iter()
        .filter(|e| e.event_kind == 0)
        .collect();

    if !is_beam && !miss_events.is_empty() {
        let max_slices = 18usize;
        let stride = (miss_events.len() / max_slices).max(1);
        let selected_misses: Vec<_> = miss_events.iter().step_by(stride).take(max_slices).collect();
        let _ = writeln!(
            out,
            "- {} ({} / {} {}):",
            tr(
                lang,
                "关键空枪前 350ms 靶面微距慢动作回放 ( offsets: -320ms -> -160ms -> -80ms -> -40ms -> -16ms -> 0ms 开火 )",
                "350ms Pre-Miss Target-Plane Micro-Replays (-320ms -> -160ms -> -80ms -> -40ms -> -16ms -> 0ms Fire)"
            ),
            selected_misses.len(),
            miss_events.len(),
            tr(lang, "发空枪", "misses")
        );
        out.push_str("```text
");
        let offsets_ms: [f32; 6] = [-320.0, -160.0, -80.0, -40.0, -16.0, 0.0];
        for (idx, ev) in selected_misses.iter().enumerate() {
            let t0 = ev.t_offset_ms as f32;
            let uid = ev.target_uid;
            let meta_opt = seq.target_meta(uid);
            let (r_cm, h_cm, c_kind) = meta_opt
                .map(|m| {
                    let (r, h) = collider_half_extent_cm(m);
                    (r, h, m.collider_kind)
                })
                .unwrap_or((45.0, 45.0, 0));

            // 计算目标在该 160ms 窗口内的移动速度与方向
            let tgt_motion = match (
                seq.sample_at((t0 - 160.0).max(0.0)),
                seq.sample_at(t0),
            ) {
                (Some(fa), Some(fb)) => match (fa.target_pos(uid), fb.target_pos(uid)) {
                    (Some(pa), Some(pb)) => {
                        let dy = pb[1] - pa[1];
                        let dz = pb[2] - pa[2];
                        let dx = pb[0] - pa[0];
                        let spd_cm_s = ((dx * dx + dy * dy + dz * dz).sqrt()) / 0.16;
                        if spd_cm_s < 15.0 {
                            "static".to_string()
                        } else {
                            format!("mov({:.0}cm/s,dY={:+.0},dZ={:+.0})", spd_cm_s, dy, dz)
                        }
                    }
                    _ => "unknown".to_string(),
                },
                _ => "unknown".to_string(),
            };

            let mut steps_str = Vec::with_capacity(offsets_ms.len());
            for &dt in &offsets_ms {
                let tp = (t0 + dt).clamp(0.0, seq.duration_ms as f32);
                if let Some(f_cur) = seq.sample_at(tp) {
                    let spd = seq
                        .sample_at((tp - 16.0).max(0.0))
                        .map(|f_prev| angular_speed_deg_s(&f_prev, &f_cur))
                        .unwrap_or(0.0);
                    if let Some(tpos) = f_cur.target_pos(uid) {
                        if let Some(off) = project_ray_to_target_plane(
                            f_cur.cam_pos,
                            tpos,
                            f_cur.pitch_deg,
                            f_cur.yaw_deg,
                        ) {
                            let (ur, vr, rn) =
                                compute_replay_shape_r_norm(off.x, off.y, r_cm, h_cm, c_kind);
                            steps_str.push(format!(
                                "{:.0}ms:({:+.2}R,{:+.2}R|r={:.2}| aspd={:.0}°/s)",
                                dt, ur, vr, rn, spd
                            ));
                            continue;
                        }
                    }
                }
                steps_str.push(format!("{:.0}ms:(off-view)", dt));
            }
            let _ = writeln!(
                out,
                "Miss#{} @{:.2}s [tgt#{} {}]: {}",
                idx + 1,
                t0 * 1e-3,
                uid,
                tgt_motion,
                steps_str.join(" -> ")
            );
        }
        out.push_str("```
");
    } else {
        // 连续跟靶或 0 空枪局：提取最大脱靶偏移 / 高速变向的 Top 8 关键窗口（每个窗口 400ms 轨迹）
        let _ = writeln!(
            out,
            "- {}:",
            tr(
                lang,
                "跟靶关键脱靶 / 靶标变向微距回放切片 (400ms 窗口)",
                "Key Tracking Off-Target / Reversal Micro-Replay Windows (400ms)"
            )
        );
        out.push_str("```text
");
        let mut worst_points: Vec<(f32, f32, u16)> = Vec::new();
        let mut scanned_valid_proj_cnt = 0usize;
        let mut t_scan = 200.0f32;
        while t_scan + 200.0 <= seq.duration_ms as f32 {
            if let Some(f_cur) = seq.sample_at(t_scan) {
                if let Some((uid, tpos, _)) = seq.resolve_guide_target(&f_cur) {
                    if let Some(meta) = seq.target_meta(uid) {
                        let (r_cm, h_cm) = collider_half_extent_cm(meta);
                        if let Some(off) = project_ray_to_target_plane(
                            f_cur.cam_pos,
                            tpos,
                            f_cur.pitch_deg,
                            f_cur.yaw_deg,
                        ) {
                            scanned_valid_proj_cnt += 1;
                            let (_, _, rn) = compute_replay_shape_r_norm(
                                off.x,
                                off.y,
                                r_cm,
                                h_cm,
                                meta.collider_kind,
                            );
                            if rn > 1.05 {
                                worst_points.push((rn, t_scan, uid));
                            }
                        }
                    }
                }
            }
            t_scan += 250.0;
        }
        worst_points.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut picked_times: Vec<f32> = Vec::new();
        for (rn, t_center, uid) in worst_points {
            if picked_times.len() >= 8 {
                break;
            }
            if picked_times.iter().any(|&pt| (pt - t_center).abs() < 1_200.0) {
                continue;
            }
            picked_times.push(t_center);
            let meta_opt = seq.target_meta(uid);
            let (r_cm, h_cm, c_kind) = meta_opt
                .map(|m| {
                    let (r, h) = collider_half_extent_cm(m);
                    (r, h, m.collider_kind)
                })
                .unwrap_or((45.0, 45.0, 0));
            let mut steps = Vec::new();
            for dt in [-200.0f32, -100.0, 0.0, 100.0, 200.0] {
                let tp = (t_center + dt).clamp(0.0, seq.duration_ms as f32);
                if let Some(fc) = seq.sample_at(tp) {
                    let spd = seq
                        .sample_at((tp - 16.0).max(0.0))
                        .map(|fp| angular_speed_deg_s(&fp, &fc))
                        .unwrap_or(0.0);
                    if let Some(tpos) = fc.target_pos(uid) {
                        if let Some(off) = project_ray_to_target_plane(
                            fc.cam_pos,
                            tpos,
                            fc.pitch_deg,
                            fc.yaw_deg,
                        ) {
                            let (ur, vr, r_n) =
                                compute_replay_shape_r_norm(off.x, off.y, r_cm, h_cm, c_kind);
                            steps.push(format!(
                                "{:+.0}ms:({:+.2}R,{:+.2}R|r={:.2}|aspd={:.0}°/s)",
                                dt, ur, vr, r_n, spd
                            ));
                        }
                    }
                }
            }
            let _ = writeln!(
                out,
                "OffTarget @{:.2}s (peak_r={:.2}R, tgt#{}): {}",
                t_center * 1e-3,
                rn,
                uid,
                steps.join(" -> ")
            );
        }
        if picked_times.is_empty() {
            if scanned_valid_proj_cnt > 0 {
                out.push_str("All sampled frames stayed within <=1.05R target boundary.
");
            } else {
                out.push_str("No valid target projections in sampled frames (target absent or projection unavailable).
");
            }
        }
        out.push_str("```
");
    }

    // 4) 三档专属：全程 10Hz（每 100ms）连续预投影靶面轨迹流
    if tier == AiReplayDetailTier::Tier3FullTrajectory {
        let _ = writeln!(
            out,
            "- {}:",
            tr(
                lang,
                "三档专属 · 10Hz (每 100ms) 连续预投影靶面轨迹流 (10Hz Continuous Trajectory)",
                "Tier 3 Exclusive · 10Hz (100ms) Pre-Projected Target-Plane Trajectory"
            )
        );
        out.push_str("```csv
");
        out.push_str("t_s,pitch_deg,yaw_deg,aim_spd_deg_s,guide_uid,u_r,v_r,r_norm,on_target,alive_cnt
");
        let mut t_ms = 0.0f32;
        let mut prev_f = seq.sample_at(0.0);
        while t_ms <= seq.duration_ms as f32 {
            if let Some(cur_f) = seq.sample_at(t_ms) {
                let spd = prev_f
                    .as_ref()
                    .map(|pf| angular_speed_deg_s(pf, &cur_f))
                    .unwrap_or(0.0);
                let (uid_s, ur_s, vr_s, rn_s, on_s) =
                    if let Some((uid, tpos, _)) = seq.resolve_guide_target(&cur_f) {
                        if let Some(meta) = seq.target_meta(uid) {
                            let (r_cm, h_cm) = collider_half_extent_cm(meta);
                            if let Some(off) = project_ray_to_target_plane(
                                cur_f.cam_pos,
                                tpos,
                                cur_f.pitch_deg,
                                cur_f.yaw_deg,
                            ) {
                                let (ur, vr, rn) = compute_replay_shape_r_norm(
                                    off.x,
                                    off.y,
                                    r_cm,
                                    h_cm,
                                    meta.collider_kind,
                                );
                                (
                                    uid.to_string(),
                                    format!("{:+.2}", ur),
                                    format!("{:+.2}", vr),
                                    format!("{:.2}", rn),
                                    if rn <= 1.0 { "1" } else { "0" },
                                )
                            } else {
                                (uid.to_string(), "NA".into(), "NA".into(), "NA".into(), "0")
                            }
                        } else {
                            (uid.to_string(), "NA".into(), "NA".into(), "NA".into(), "0")
                        }
                    } else {
                        ("0".into(), "NA".into(), "NA".into(), "NA".into(), "0")
                    };
                let _ = writeln!(
                    out,
                    "{:.1},{:+.2},{:+.2},{:.1},{},{},{},{},{},{}",
                    t_ms * 1e-3,
                    cur_f.pitch_deg,
                    cur_f.yaw_deg,
                    spd,
                    uid_s,
                    ur_s,
                    vr_s,
                    rn_s,
                    on_s,
                    cur_f.targets.len()
                );
                prev_f = Some(cur_f);
            }
            t_ms += 100.0;
        }
        out.push_str("```
");
    }

    out
}

pub(super) fn format_web_ai_markdown_or_txt(
    rows: &[ObjectiveSessionRow],
    extra_sections: &[String],
    tier: AiReplayDetailTier,
    exported_at: &str,
    as_markdown: bool,
    lang: UiLang,
) -> String {
    let mut out = String::with_capacity(rows.len() * 1024 + 1024);
    let prompt = web_ai_coach_prompt_text(lang);

    if as_markdown {
        let _ = writeln!(
            out,
            "# KovaaK's Telemetry · {}\n",
            tr(
                lang,
                "网页端 AI 教练客观遥测复盘数据包",
                "Web AI Coach Objective Telemetry Package"
            )
        );
        let _ = writeln!(
            out,
            "- {}: `{}`  |  {}: **{}**  |  {}: **{}**\n",
            tr(lang, "导出时间 (UTC)", "Exported (UTC)"),
            exported_at,
            tr(lang, "包含对局数", "Sessions"),
            rows.len(),
            tr(lang, "回放信息档位", "Replay Detail Tier"),
            tier.label_i18n(lang)
        );
        let _ = writeln!(
            out,
            "## {}\n\n{}\n",
            tr(lang, "给 AI 教练的分析指令（可直接整份发给 AI）", "Prompt for AI Coach"),
            prompt
        );
        let _ = writeln!(
            out,
            "## {}\n",
            tr(lang, "一、多局客观指标总览表", "1. Cross-Run Objective Summary Table")
        );
        let _ = writeln!(
            out,
            "| # | {} | {} | {} | Score | Acc% | Kills | TTK(ms) | LDLJ | {} |",
            tr(lang, "场景", "Scenario"),
            tr(lang, "时间", "Date"),
            tr(lang, "类型/模式", "Type"),
            tr(lang, "关键力学", "Key Mechanics")
        );
        let _ = writeln!(out, "|---|---|---|---|---:|---:|---:|---:|---:|---|");
        for r in rows {
            let mech = match r.mode {
                KpiMetricMode::BeamTracking => format!(
                    "OnTarget {:.1}%, Gain {}, Reversal {}, RMSE {:.2}°",
                    r.on_target_pct,
                    r.velocity_gain_mean.map_or_else(|| "—".into(), |g| format!("{g:.2}x")),
                    r.reversal_latency_ms.map_or_else(|| "—".into(), |ms| format!("{ms:.0}ms")),
                    r.steady_rmse_deg
                ),
                KpiMetricMode::BeamSwitching => format!("Stop Delay {:.1}ms", r.overkill_stop_delay_ms),
                KpiMetricMode::Click => format!(
                    "OnTarget1st {:.1}%, Overshoot {:.1}%, TTFS {:.0}ms, Drift {:.3}R",
                    r.on_target_initial_pct, r.overshoot_pct, r.total_ttfs_ms, r.pre_click_drift_norm
                ),
            };
            let ttk_s = if r.kills_total > 0 && r.avg_ttk_ms > 0.0 {
                format!("{:.1}", r.avg_ttk_ms)
            } else {
                "—".to_string()
            };
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} ({}) | {:.1} | {:.1}% | {} | {} | {:.2} | {} |",
                r.entry_index,
                markdown_text(&r.scenario_name),
                markdown_text(&r.timestamp),
                r.category_label,
                r.mode_tag,
                r.official_score,
                r.accuracy_pct,
                r.kills_total,
                ttk_s,
                r.ldlj,
                mech
            );
        }
        let _ = writeln!(
            out,
            "\n## {}\n",
            tr(lang, "二、各局详细 3D 靶面与生物力学指标", "2. Per-Run 3D & Biomechanics Details")
        );
    } else {
        let _ = writeln!(
            out,
            "=== KovaaK's Telemetry · {} ===",
            tr(
                lang,
                "网页端 AI 教练客观遥测报告 (纯文本)",
                "Web AI Coach Objective Report (TXT)"
            )
        );
        let _ = writeln!(out, "Exported UTC: {} | Sessions: {}\n", exported_at, rows.len());
        let _ = writeln!(out, "[AI Coach Prompt]\n{}\n", prompt);
        let _ = writeln!(out, "================================================================");
    }

    for r in rows {
        let sens_str = match (r.dpi, r.horizontal_sens, r.cm_per_360) {
            (Some(dpi), Some(hs), Some(cm)) => {
                format!("DPI {} · {} {:.3} · {:.2} cm/360°", dpi, markdown_text(&r.sens_scale), hs, cm)
            }
            (_, _, Some(cm)) => format!("{:.2} cm/360°", cm),
            _ => tr(lang, "未记录灵敏度", "Sensitivity not recorded").to_string(),
        };
        if as_markdown {
            let _ = writeln!(out, "### #{}: {} ({})", r.entry_index, markdown_text(&r.scenario_name), markdown_text(&r.timestamp));
        } else {
            let _ = writeln!(out, "\n--- #{}: {} ({}) ---", r.entry_index, r.scenario_name, r.timestamp);
        }
        let _ = writeln!(
            out,
            "- Meta: {} | {} | {:.1}s | FOV {:.1}° | {} | coord=`{}` | file=`{}`",
            r.category_label,
            r.mode_tag,
            r.duration_sec,
            r.fov_horizontal,
            sens_str,
            inline_text(&r.coordinate_system),
            inline_text(&r.source_file)
        );
        let _ = writeln!(
            out,
            "- Official: Score {:.1} | Acc {:.2}% ({}/{}) | Kills {} | Avg TTK {:.1}ms (P90 {:.1}ms)",
            r.official_score,
            r.accuracy_pct,
            r.shots_hit,
            r.shots_fired,
            r.kills_total,
            r.avg_ttk_ms,
            r.p90_ttk_ms
        );
        if r.tracking_applicable {
            let iq = match r.velocity_gain_p25_p75 {
                Some([p25, p75]) => format!("[{:.2}, {:.2}]", p25, p75),
                None => "—".to_string(),
            };
            let _ = writeln!(
                out,
                "- Tracking: On-Target {:.1}% | Velocity Gain {} (IQR {}) | Reversal Latency {} | Steady RMSE {:.2}°",
                r.on_target_pct,
                r.velocity_gain_mean.map_or_else(|| "—".into(), |g| format!("{g:.3}")),
                iq,
                r.reversal_latency_ms.map_or_else(|| "—".into(), |ms| format!("{ms:.1}ms")),
                r.steady_rmse_deg
            );
            if !r.weakest_8way_summary.is_empty() {
                let _ = writeln!(out, "- Weakest 8-Way Sector: {}", r.weakest_8way_summary);
            }
        }
        if r.mode == KpiMetricMode::BeamSwitching {
            let _ = writeln!(out, "- Switching: Overkill Stop Delay {:.1}ms", r.overkill_stop_delay_ms);
        } else if r.mode == KpiMetricMode::Click {
            let _ = writeln!(
                out,
                "- Flick & Reaction: Initial On-Target {:.1}% / Overshoot {:.1}% (avg {:.2}°) / Undershoot {:.1}% | Micro-Corr {:.1}ms | TTFM {:.1}ms | Total TTFS {:.1}ms",
                r.on_target_initial_pct,
                r.overshoot_pct,
                r.avg_overshoot_deg,
                r.undershoot_pct,
                r.avg_micro_corr_ms,
                r.ttfm_ms,
                r.total_ttfs_ms
            );
            let _ = writeln!(
                out,
                "- Switching & Click Pull: Path Efficiency {:.3} | Overkill Stop Delay {:.1}ms | Pre-Click 12ms Drift {:.3}R ({})",
                r.path_eff_ratio,
                r.overkill_stop_delay_ms,
                r.pre_click_drift_norm,
                if r.pre_click_dir.is_empty() { "—".to_owned() } else { markdown_text(&r.pre_click_dir) }
            );
        }
        let _ = writeln!(
            out,
            "- Smoothness: LDLJ {:.2} | Velocity CV {:.3} | 8-25Hz Motion-Band Power Ratio {:.4}",
            r.ldlj, r.velocity_cv, r.tremor_8_25hz
        );
        if !r.is_backfill {
            let _ = writeln!(
                out,
                "- 3D Spatial: Hit Centroid ({:+.3}, {:+.3}) | Miss Centroid ({:+.3}, {:+.3}) | Bullseye {:.1}% | Far Miss >1.5R {:.1}% | Quadrants TL {:.1}% / TR {:.1}% / BL {:.1}% / BR {:.1}%",
                r.hit_centroid_u,
                r.hit_centroid_v,
                r.miss_centroid_u,
                r.miss_centroid_v,
                r.bullseye_pct,
                r.far_miss_pct,
                r.quad_tl,
                r.quad_tr,
                r.quad_bl,
                r.quad_br
            );
        } else {
            let _ = writeln!(
                out,
                "- 3D Spatial: Backfilled RawInput session (no 3D target coords; skip spatial/ring/quadrant conclusions)"
            );
        }
        if !r.fatigue_summary.is_empty() {
            let _ = writeln!(out, "- Intra-Run Performance: {}", r.fatigue_summary);
        }
        if let Some(extra) = extra_sections.get(r.entry_index.saturating_sub(1)) {
            if !extra.is_empty() {
                out.push_str(extra);
            }
        }
        out.push('\n');
    }
    out
}

// Keep telemetry strings on one line and inside the existing Markdown span/fence.
fn inline_text(field: &str) -> std::borrow::Cow<'_, str> {
    if field.contains(['`', '\r', '\n', '\0']) {
        field.replace(['\r', '\n', '\0'], " ").replace('`', "ˋ").into()
    } else {
        field.into()
    }
}

fn markdown_text(field: &str) -> String {
    inline_text(field).replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
        .replace('|', "&#124;").replace('[', "&#91;").replace(']', "&#93;")
}

fn csv_escape(field: &str) -> String {
    // CSV quoting alone does not stop a spreadsheet from interpreting a text cell as a formula.
    let trimmed = field.trim_start_matches(|c: char| c.is_whitespace() || c.is_control() || c == '\u{feff}');
    let prefix = if trimmed.starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠']) { "'" } else { "" };
    if field.contains(',') || field.contains('"') || field.contains('\n') || field.contains('\r') {
        format!("\"{prefix}{}\"", field.replace('"', "\"\""))
    } else {
        format!("{prefix}{field}")
    }
}

#[cfg(test)]
#[test]
fn w7_k2_csv_formulas_and_markdown_breakouts() {
    for prefix in ["=", "+", "-", "@", "\t=", "\u{feff}  +", "\r\n@"] {
        let cell = csv_escape(&format!("{prefix}SUM(1,\"2\")"));
        assert!(cell.starts_with("\"'") && cell.ends_with('"'));
        assert!(cell.contains("\"\"2\"\""));
    }
    assert_eq!(csv_escape("1wall 🎯"), "1wall 🎯");
    let label = markdown_text("x\n```\r<img src=x>|[y]");
    assert!(!label.contains(['\n', '\r', '`', '<', '>', '|', '[', ']']));
}

pub(super) fn format_web_ai_csv(rows: &[ObjectiveSessionRow]) -> String {
    // 附带 UTF-8 BOM，确保 Windows Excel 与网页端表格工具打开中文列名不乱码
    let mut out = String::from("\u{FEFF}");
    out.push_str(
        "index,scenario_name,timestamp,category,mode,coordinate_system,duration_sec,fov_deg,dpi,cm_per_360,official_score,accuracy_pct,shots_hit,shots_fired,kills_total,avg_ttk_ms,p90_ttk_ms,on_target_pct,velocity_gain_mean,reversal_latency_ms,steady_rmse_deg,weakest_8way,on_target_initial_pct,overshoot_pct,undershoot_pct,avg_micro_corr_ms,ttfm_ms,total_ttfs_ms,path_efficiency_ratio,overkill_stop_delay_ms,ldlj,velocity_cv,tremor_8_25hz_ratio,pre_click_12ms_drift_norm,pre_click_dir,hit_centroid_u,hit_centroid_v,miss_centroid_u,miss_centroid_v,bullseye_pct,far_miss_gt_1_5_pct,source_file\n",
    );
    for r in rows {
        let click = r.mode == KpiMetricMode::Click;
        let cell = |valid: bool, value: f32, decimals: usize| {
            if valid {
                format!("{value:.decimals$}")
            } else {
                String::new()
            }
        };
        let fields = [
            r.entry_index.to_string(),
            csv_escape(&r.scenario_name),
            csv_escape(&r.timestamp),
            csv_escape(&r.category_label),
            csv_escape(&r.mode_tag),
            csv_escape(&r.coordinate_system),
            format!("{:.1}", r.duration_sec),
            format!("{:.1}", r.fov_horizontal),
            r.dpi.map(|d| d.to_string()).unwrap_or_default(),
            r.cm_per_360
                .map(|c| format!("{:.2}", c))
                .unwrap_or_default(),
            format!("{:.2}", r.official_score),
            format!("{:.2}", r.accuracy_pct),
            r.shots_hit.to_string(),
            r.shots_fired.to_string(),
            r.kills_total.to_string(),
            format!("{:.2}", r.avg_ttk_ms),
            format!("{:.2}", r.p90_ttk_ms),
            cell(r.tracking_applicable, r.on_target_pct, 2),
            r.velocity_gain_mean
                .map(|g| format!("{g:.3}"))
                .unwrap_or_default(),
            r.reversal_latency_ms
                .map(|ms| format!("{ms:.2}"))
                .unwrap_or_default(),
            cell(r.tracking_applicable, r.steady_rmse_deg, 3),
            csv_escape(&r.weakest_8way_summary),
            cell(click, r.on_target_initial_pct, 2),
            cell(click, r.overshoot_pct, 2),
            cell(click, r.undershoot_pct, 2),
            cell(click, r.avg_micro_corr_ms, 2),
            cell(click, r.ttfm_ms, 2),
            cell(click, r.total_ttfs_ms, 2),
            cell(click, r.path_eff_ratio, 3),
            cell(
                r.mode != KpiMetricMode::BeamTracking,
                r.overkill_stop_delay_ms,
                2,
            ),
            format!("{:.3}", r.ldlj),
            format!("{:.3}", r.velocity_cv),
            format!("{:.4}", r.tremor_8_25hz),
            cell(click, r.pre_click_drift_norm, 4),
            if click {
                csv_escape(&r.pre_click_dir)
            } else {
                String::new()
            },
            format!("{:.4}", r.hit_centroid_u),
            format!("{:.4}", r.hit_centroid_v),
            format!("{:.4}", r.miss_centroid_u),
            format!("{:.4}", r.miss_centroid_v),
            format!("{:.2}", r.bullseye_pct),
            format!("{:.2}", r.far_miss_pct),
            csv_escape(&r.source_file),
        ];
        out.push_str(&fields.join(","));
        out.push('\n');
    }
    out
}

// Only DTO fields may cross the export boundary. Preserve the original numeric
// precision and do not turn missing legacy measurements into serde defaults.
fn retain_recorded_fields(typed: &mut Value, raw: &Value) {
    match (typed, raw) {
        (Value::Object(fields), Value::Object(source)) => {
            fields.retain(|key, child| {
                let Some(original) = source.get(key) else { return false };
                retain_recorded_fields(child, original);
                true
            });
        }
        (Value::Array(items), Value::Array(source)) => {
            for (child, original) in items.iter_mut().zip(source) {
                retain_recorded_fields(child, original);
            }
        }
        (Value::Number(n), Value::Number(original)) => *n = original.clone(),
        _ => {}
    }
}

/// 按选定回放档位生成严格客观的单局 JSON `Value`（本地 Agent 瘦身导出与网页端 `CombinedJson` 共享同一口径）
pub(super) fn build_tiered_objective_json_value(
    raw_str: &str,
    mut report: AiCoachSessionReport,
    replay_loaded: Option<&(SessionReplayData, ReplaySequence)>,
    tier: AiReplayDetailTier,
    lang: UiLang,
) -> Result<Value, String> {
    // Events are omitted or encoded as CSV. Avoid building a second full event tree.
    let shots = std::mem::take(&mut report.shot_events);
    let mut val = serde_json::to_value(&report).map_err(|e| e.to_string())?;
    report.shot_events = shots;
    retain_recorded_fields(&mut val, &serde_json::from_str(raw_str).map_err(|e| e.to_string())?);
    strip_subjective_fields_from_json_value(&mut val);

    if let Value::Object(ref mut map) = val {
        // 重新导出只使用本次通过校验的回放。独立文件写入成功后再补回引用。
        map.remove("replay_ai_digest");
        map.remove("replay_file");
        map.insert(
            "export_replay_tier".to_string(),
            Value::String(tier.short_tag().to_string()),
        );
        // 旧报告需要在删去逐发证据前完成判型，保证三档本地简报口径相同。
        let is_beam = kpi_metric_mode(&report) != KpiMetricMode::Click;
        map.insert("is_beam_tracking_session".to_string(), Value::Bool(is_beam));
        if is_beam {
            // 历史版本的逐 tick 事件不是点击，不能再包装成逐发样本。
            map.insert("shot_events".to_string(), Value::Array(Vec::new()));
            map.remove("shot_events_compact_csv");
        }
        match tier {
            AiReplayDetailTier::Tier1Summary => {
                // 一档省流模式：剥离占 93% 体积的 shot_events 与 576 格密度网格，同时移除未随包交付的悬空侧车引用
                map.remove("shot_events");
                map.remove("shot_events_compact_csv");
                map.insert(
                    "replay_digest_status".to_string(),
                    Value::String("omitted_tier1".to_string()),
                );
                if let Some(Value::Object(ref mut hm)) = map.get_mut("accuracy_heatmap") {
                    hm.remove("tracking_density_grid");
                }
            }
            AiReplayDetailTier::Tier2KeyReplay | AiReplayDetailTier::Tier3FullTrajectory => {
                // 二档/三档：将冗长重复键名的 shot_events JSON 对象数组替换为紧凑 CSV 表 + 预投影回放摘要
                if !is_beam && !report.shot_events.is_empty() {
                    map.remove("shot_events");
                    map.insert(
                        "shot_events_compact_csv".to_string(),
                        Value::String(format_compact_shot_events_block(&report, lang)),
                    );
                }
                if let Some((_, seq)) = replay_loaded {
                    map.insert(
                        "replay_ai_digest".to_string(),
                        Value::String(format_replay_digest_for_ai(
                            seq,
                            Some(&report),
                            tier,
                            lang,
                        )),
                    );
                    map.insert(
                        "replay_digest_status".to_string(),
                        Value::String("embedded".to_string()),
                    );
                } else {
                    map.insert(
                        "replay_digest_status".to_string(),
                        Value::String("unavailable_sidecar_missing_or_corrupt".to_string()),
                    );
                }
            }
        }
    }
    Ok(val)
}
