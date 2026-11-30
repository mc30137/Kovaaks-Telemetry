# Route 3 遥测 JSON 字段规格说明（`DATA_SCHEMA.md`）

每份导出至 `exported_sessions/` 的 `.json` 文件均对应一次完整对局的 500Hz UE4 内存采样 + 1000Hz RawInput + KovaaK's `.perf` 官方对账报告（归一化半径 `R = 1.0` 代表目标碰撞半径）。

## 1. 顶层结构概览

- `schema_version`: 数据协议版本号。
- `session_meta`: 对局元信息：
  - `scenario_name` / `scenario_hash` / `timestamp_utc` / `duration_sec` / `fov_horizontal`
  - `sampling_rate_hz`（内存采样率，通常约 500Hz）、`raw_input_rate_hz`（鼠标原始输入率）
  - `integrity_check`: `{ perf_file_matched, official_shots_fired, telemetry_shots_fired, official_shots_hit, telemetry_shots_hit, official_score, opening_baseline_compensated_fired, opening_baseline_compensated_hit }`
  - `sensitivity`（可选，纯客观物理测量参数）：`{ dpi, horizontal_sens, sens_scale, cm_per_360, source, empirical_cm_per_360, empirical_yaw_r2, accel_suspected, mid_run_changed }` —— `empirical_cm_per_360` 为 1000Hz RawInput ΔX 与 500Hz ΔYaw 实测回归反推值（`0` = 样本不足），`empirical_yaw_r2` 为回归 R²，`accel_suspected` 为疑似鼠标加速/非线性（样本充分且 R² < 0.94），`mid_run_changed` 为局中改敏（灵敏度分桶时应剔除此局）。仅记录硬件/游戏换算参数，**不包含**任何应用内评分、评级或调参建议
- `overall_summary`: `{ accuracy_pct, kills_total, avg_ttk_ms, median_ttk_ms, p90_ttk_ms }`
  - 注意：`kills_total == 0` 时 `avg_ttk_ms` 等均为 `0.0`（表示无击杀样本）。
- `is_beam_tracking_session`: 布尔值。为 `true` 时表示连续光束武器跟靶（已抑制逐 tick 伪甩枪事件，`shot_events` 为空）。

> **数据纯净性声明**：导出至 `exported_sessions/` 的遥测 JSON 与 `manifest.json` **严格不包含任何应用内主观评分（如能力总分、评级、手部紧张度评分或教练总结）**，确保本地 AI Agent 独立基于客观 3D 与运动学测量值进行诊断。

## 2. 靶面空间分布 `accuracy_heatmap`

- `coordinate_system`:
  - `"view_aligned_target_plane_normalized_uv"`：有效 3D 视图切平面归一化坐标（`u` 向右为正，`v` 向上为正，`r <= 1.0` 为命中）。
  - `"backfilled_rawinput_only_no_3d_target_pos"`：纯 RawInput 离线回填，**无 3D 坐标**，禁止将五环/四象限视为真实空间表现。
- `hit_centroid` / `miss_centroid`: 命中与脱靶质心 `{ u, v }`（单位 `R`）。
- `spread_std`: `{ u_std, v_std }`（1σ 标准差）。
- `quadrant_distribution_pct`: `top_right`、`top_left`、`bottom_left`、`bottom_right` 占比（%）。
- `radial_zone_pct`: 五环占比（靶心 `0~0.33R`、内环 `0.33~0.66R`、边缘 `0.66~1.0R`、近距脱靶 `1.0~1.5R`、远距脱靶 `>1.5R`）。
- `miss_direction_rose_deg`: 8 方向脱靶玫瑰图百分比。
- `tracking_density_grid`（可选）: 连续跟靶/光束转火的 `24 × 24` 靶面停留密度矩阵（`extent_r = 2.5`，记录每格帧数）。

## 3. 甩枪与反应漏斗（点击 / 动态点射 / 离散转火）

- `flick_kinetics`: `{ total_flicks_analyzed, avg_flick_angle_deg, avg_peak_angular_velocity_deg_s, initial_landing_classification_pct: { on_target_initial, overshoot, undershoot }, avg_overshoot_magnitude_deg, avg_undershoot_magnitude_deg, avg_micro_correction_duration_ms }`
- `reaction_time_funnel_ms`: 四段耗时均值（`ttfm_visual_confirmation_avg`、`primary_flick_transit_avg`、`micro_correction_avg`、`trigger_confirmation_delay_avg`、`total_ttfs_avg`）。
- `directional_anisotropy_8way`: `E / NE / N / NW / W / SW / S / SE` 8 个拉枪方向的 `{ count, acc_pct, overshoot_pct, undershoot_pct, avg_peak_vel, path_eff }`。
- `target_switching`: `{ avg_path_efficiency_ratio, avg_overkill_stop_delay_ms, nearest_neighbor_selection_optimality_pct }`。

## 4. 跟靶动力学 `tracking_analysis`（跟枪场景重点）

- `applicable`: 是否触发连续跟靶同步分析。
- `velocity_gain_mean` & `velocity_gain_p25_p75`: 速度增益（`1.0` 为完全同步，`<1.0` 偏滞后，`>1.0` 偏超前）。
- `reversal_reaction_latency_ms_avg`: 目标变向折返的平均反应延迟（ms）。
- `steady_state_rmse_deg`: 稳态角误差 RMSE（°）。
- `time_on_target_pct`: 在靶率（%）。
- `directional_8way`（可选）: 按目标瞬时屏幕运动方向切分的 8 方向统计 `{ sample_frames, duration_sec, time_on_target_pct, velocity_gain_mean, rmse_deg, avg_target_speed_deg_s, lag_pct, lead_pct }`。

## 5. 平滑度、震颤与局内疲劳

- `smoothness_and_mechanics`:
  - `log_dimensionless_jerk_avg` (`LDLJ`，越接近 `0` 越平滑)
  - `velocity_cv_steady`（匀速段速度变异系数，越低越稳）
  - `high_freq_tremor_8_25hz_power_ratio`（8–25Hz 生理震颤功率比，`> 0.18` 为紧绷预警）
  - `click_disturbance`: 点击前 12ms 肌肉牵拉漂移 `{ avg_pre_click_12ms_drift_norm, click_tension_induced_misses_count, dominant_pull_direction }`
- `intra_run_fatigue_segments`: 局内分时间段（如 `0-20s`, `20-40s`, `40-60s`）的命中率、TTK、LDLJ、TTFM 走势。
