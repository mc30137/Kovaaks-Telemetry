# Route 3 遥测 JSON 字段规格说明（`DATA_SCHEMA.md`）

导出 JSON 记录每局可用的 UE4 内存遥测、RawInput 事件和 KovaaK's 官方对账；500Hz 是目标内存采集频率，实际采样率由报告给出，RawInput 实际事件率不等于设备额定回报率。旧档、回填、暂停及不完整对局可能缺少部分证据（归一化半径 `R = 1.0` 代表目标碰撞半径）。

> 字段契约覆盖 Task G（2D/3D 双模回放侧车）、Task I（碰撞体三态贯穿与回放瘦身）、Task J（回合生命周期 + 混合靶形态 + 稳健热力图）。旧版 JSON 缺失的新字段一律走 `#[serde(default)]`，读取端按本文「兼容与回退口径」降级，不得当作真实测量值。

## 1. 顶层结构概览

- `schema_version`: 数据协议版本号。
- `session_meta`: 对局元信息：
  - `scenario_name` / `scenario_hash` / `timestamp_utc` / `fov_horizontal`
  - `duration_sec`：本局**有效采集时长**（已按 `.perf` 同目录 `Stats.csv` 实测裁掉赛前菜单；1000s 场景预算不等于本局实际时长）。
  - `scenario_budget_sec`：`.perf` 原始场景预算（秒）。仅当与 Stats 实测时长偏差 > 5s 时非 `0.0`，用于区分「场景设定 1000s」与「本局实际只打 72s」；**不得把预算当实际时长**。
  - `sampling_rate_hz`（内存采样率，通常约 500Hz）、`raw_input_rate_hz`（采集区间实际收到的 `WM_INPUT` 鼠标事件数/秒；静止或旧回放无事件计数时为 `0`，不代表设备标称回报率）
  - `integrity_check.incomplete_frame_data` 为真表示逐帧数据或有效训练时长无法对账（保留官方成绩，跳过依赖完整轨迹的教练分析）。
  - `integrity_check`: `{ incomplete_frame_data, perf_file_matched, official_shots_fired, telemetry_shots_fired, official_shots_hit, telemetry_shots_hit, official_score, opening_baseline_compensated_fired, opening_baseline_compensated_hit }`
  - `sensitivity`（可选，纯客观物理测量参数）：`{ dpi, horizontal_sens, sens_scale, cm_per_360, source, empirical_cm_per_360, empirical_yaw_r2, accel_suspected, mid_run_changed }` —— `empirical_cm_per_360` 为 1000Hz RawInput ΔX 与 500Hz ΔYaw 实测回归反推值（`0` = 样本不足），`empirical_yaw_r2` 为回归 R²，`accel_suspected` 为疑似鼠标加速/非线性（样本充分且 R² < 0.94），`mid_run_changed` 为局中改敏（灵敏度分桶时应剔除此局）。仅记录硬件/游戏换算参数，**不包含**任何应用内评分、评级或调参建议
- `overall_summary`: `{ accuracy_pct, kills_total, avg_ttk_ms, median_ttk_ms, p90_ttk_ms }`
  - 注意：`kills_total == 0` 时 `avg_ttk_ms` 等均为 `0.0`（表示无击杀样本）。
- `is_beam_tracking_session`: 布尔值。为 `true` 时表示光束武器跟靶或转火（已抑制逐 tick 伪甩枪事件，`shot_events` 为空）。
- `replay_file`（可选，Task G）：本局回放侧车文件名（相对主报告同目录，如 `SmoothBot_1795372990.replay.json`）；缺失表示该局没有回放数据（离线回填、旧版本会话或采集时回放被禁用）。

> **数据纯净性声明**：遥测报告不包含应用内能力总分、评级或手部紧张度评分；`manifest.json` 是状态索引，可能含 Agent 后续写入的简短复盘摘要。索引/旧总结不是新的独立测量证据。

## 2. 靶面空间分布 `accuracy_heatmap`

- `coordinate_system`:
  - `"view_aligned_target_plane_normalized_uv"`：有效 3D 视图切平面归一化坐标（`u` 向右为正，`v` 向上为正，`r <= 1.0` 为命中）。
  - `"backfilled_rawinput_only_no_3d_target_pos"`：纯 RawInput 离线回填，**无 3D 坐标**，禁止将五环/四象限视为真实空间表现。
- `hit_centroid` / `miss_centroid`: 命中与脱靶质心 `{ u, v }`（单位 `R`）。
- `spread_std`: `{ u_std, v_std }`（1σ 标准差）。
- `quadrant_distribution_pct`: `top_right`、`top_left`、`bottom_left`、`bottom_right` 占比（%）。
- `radial_zone_pct`: 五环占比（靶心 `0~0.33R`、内环 `0.33~0.66R`、边缘 `0.66~1.0R`、近距脱靶 `1.0~1.5R`、远距脱靶 `>1.5R`）。
- `miss_direction_rose_deg`: 8 方向脱靶玫瑰图百分比（`E_0` / `NE_45` / `N_90` / `NW_135` / `W_180` / `SW_225` / `S_270` / `SE_315`）。
- `primary_collider_kind`（Task I，旧 JSON 缺省 `0`）：本局主目标碰撞体形态，`0 = Sphere`、`1 = Capsule`、`2 = Box`。混合靶场景按「与视线夹角最小的主目标」逐帧投票取众数，不得取全场首个 Bot。
- `primary_target_aspect`（Task I，旧 JSON 缺省 `0.0`）：主目标垂直半高与水平半宽之比 `half_height / radius`。
  - 球体 / 立方体恒为 `1.0`；胶囊柱体由 `1.0 + (半高偏移 / R)` 表达，必须 `>= 1.0`。
  - 读取端回退：`<= 0.01` 视为未采集；`kind == 1 && aspect < 1.0` 为旧存档未自愈，渲染/UI 按 `min(1.0 + aspect, 5.0)` 修正。
- `tracking_density_grid`（可选，Task I/J）: 连续跟靶/光束转火的 2D 靶面停留密度矩阵：
  - `grid_size`: 网格边长（默认 `24`，即 `24 × 24 = 576` 格）。
  - `extent_r`: 网格覆盖半宽（归一化靶半径倍率，默认 `2.5`，即 `u, v ∈ [-2.5, +2.5]`）。
  - `total_samples`: 纳入统计的总有效采样帧/事件数。
  - `in_bounds_samples`: 落入 `[-extent_r, +extent_r]^2` 的有效样本数（等于 `cells` 求和）。
  - `cells`: 行优先计数数组（长度 `grid_size * grid_size`）。`row = 0` 对应顶部 `+extent_r`，`row = grid_size - 1` 对应底部 `-extent_r`；`col = 0` 对应左侧 `-extent_r`，`col = grid_size - 1` 对应右侧 `+extent_r`。每格中心 `u = (col + 0.5) / grid_size * 2 * extent_r - extent_r`，`v = extent_r - (row + 0.5) / grid_size * 2 * extent_r`。
  - 无逐发事件的光束转火会话（`tracking_analysis.applicable == false`）仍可由批采样射线生成该网格。

## 3. 逐发明细 `shot_events`

点击 / 动态点射 / 离散转火会话的逐发记录（连续光束会话为空数组）：

| 字段 | 含义 |
| :--- | :--- |
| `shot_id` | 发序（从 1 开始） |
| `t_ms` | 开火时刻（相对本局首帧，毫秒） |
| `is_hit` | 是否命中（按 `primary_collider_kind` 对应的形状范数判定） |
| `u_norm` / `v_norm` / `r_norm` | 视图切平面归一化落点与形状归一化半径（单位 `R`） |
| `target_dist_cm` / `target_radius_cm` | 开火瞬间目标距离与碰撞半径（厘米） |
| `flick_angle_deg` | 本次甩枪角（°） |
| `direction_sector` | 甩枪方向扇区（`E/NE/N/NW/W/SW/S/SE`） |
| `ttfm_ms` / `primary_flick_ms` / `micro_corr_ms` / `trigger_delay_ms` | 四段式反应漏斗拆分（ms） |
| `landing_type` / `landing_ratio` | 首次着陆分类（`ON_TARGET` / `OVERSHOOT` / `UNDERSHOOT`）与着陆比 |
| `path_eff` | 路径直度 |
| `pre_click_drift_norm` | 点击前 12ms 准心归一化偏移（单位 `R`，不测肌肉或按键力） |

## 4. 甩枪与反应漏斗（点击 / 动态点射 / 离散转火）

- `flick_kinetics`: `{ total_flicks_analyzed, avg_flick_angle_deg, avg_peak_angular_velocity_deg_s, initial_landing_classification_pct: { on_target_initial, overshoot, undershoot }, avg_overshoot_magnitude_deg, avg_undershoot_magnitude_deg, avg_micro_correction_duration_ms }`
- `reaction_time_funnel_ms`: 按运动事件分段估算的四段耗时均值（不直接测量视觉注意或主观确认过程；`ttfm_visual_confirmation_avg`、`primary_flick_transit_avg`、`micro_correction_avg`、`trigger_confirmation_delay_avg`、`total_ttfs_avg`）。
- `directional_anisotropy_8way`: `E / NE / N / NW / W / SW / S / SE` 8 个拉枪方向的 `{ count, acc_pct, overshoot_pct, undershoot_pct, avg_peak_vel, path_eff }`。
- `target_switching`: `{ avg_path_efficiency_ratio, avg_overkill_stop_delay_ms, nearest_neighbor_selection_optimality_pct }`。

## 5. 跟靶动力学 `tracking_analysis`（跟枪场景重点）

- `applicable`: 是否触发连续跟靶同步分析。
- `velocity_gain_mean` & `velocity_gain_p25_p75`: 沿目标运动方向的角速度比；`1.0` 表示速度匹配，不代表位置重合，也不能据此判断超前或滞后。均值为 0 且四分位缺失时无有效样本。
- `reversal_reaction_latency_ms_avg`: 目标变向折返的平均反应延迟（ms）；0 表示无可用样本。
- `steady_state_rmse_deg`: 稳态角误差 RMSE（°）。
- `time_on_target_pct`: 在靶率（%）。
- `max_on_target_streak_ms`: 单次最长连续不脱靶（锁靶）时长（ms）。旧存档（`v1.2.2` 及更早）缺省为 `0.0`，读取端应结合 `.replay.json` 侧车补算，且不得把 `0.0` 读成「锁靶 0 秒」。
- `directional_8way`（可选）: 按目标瞬时屏幕运动方向切分的 8 方向统计 `{ sample_frames, duration_sec, time_on_target_pct, velocity_gain_mean, rmse_deg, avg_target_speed_deg_s, lag_pct, lead_pct }`；读取端过滤 `sample_frames < 20` 的扇区后，至少两个有效方向且在靶率有差异才比较强弱。

## 6. 平滑度、高频运动与局内分段表现

- `smoothness_and_mechanics`:
  - `log_dimensionless_jerk_avg` (`LDLJ`，按同一算法与可比运动条件解释)
  - `velocity_cv_steady`（匀速段速度变异系数，越低越稳）
  - `high_freq_tremor_8_25hz_power_ratio`（8–25Hz 准心运动频带功率比；旧启发式可作线索，不能证明生理震颤、握力或肌肉紧绷）
  - `avg_angular_velocity_deg_s`（整局准心平均移动角速度，单位 `°/s`，基于 500Hz 5 点 Savitzky-Golay 平滑标量角速度序列；旧 JSON 缺省为 `0.0`）
  - `max_angular_velocity_deg_s`（整局准心最高移动角速度，单位 `°/s`；旧 JSON 缺省为 `0.0`）
  - `click_disturbance`: 点击前 12ms 肌肉牵拉漂移 `{ avg_pre_click_12ms_drift_norm, click_tension_induced_misses_count, dominant_pull_direction }`。历史字段名中的 tension/induced 为启发式标记；偏移与脱靶共现不代表手部发力导致空枪。
- `intra_run_fatigue_segments`: 局内分时间段（如 `0-20s`, `20-40s`, `40-60s`）的命中率、TTK、LDLJ、TTFM 走势。旧字段名不代表已测得疲劳，时间效果需与场景/靶分布、技能策略等替代解释区分。

## 7. 回放侧车 `<session_stem>.replay.json` 与三档高密度回放协议（Task G + AI Replay Tiers）

桌面端顶栏共享的「回放与 Token 档位」同时控制本地 Agent 导出（`exported_sessions/`，主力按量计费防超支）与网页端打包导出，原始 `output/sessions/` 始终保持完整只读不变：

- **一档 (`L1` / `Tier1Summary`)**：导出 JSON 剥离 `shot_events` 与 `tracking_density_grid`、标注 `export_replay_tier = "L1"`，**不复制** `.replay.json` 侧车（约 `~1,000 Tokens/局`），适合 10~30 局批量看长期走势；
- **二档 (`L2` / `Tier2KeyReplay`，默认推荐)**：导出 JSON 将 `shot_events` 替换为紧凑 CSV 表 `shot_events_compact_csv`（省去 87% JSON 重复键名开销），并预嵌入 `replay_ai_digest`（含 **整局 2 秒级节奏时间轴** 与 **关键空枪/脱靶前 350ms 靶面微距慢动作轨迹**：`-320ms -> -160ms -> -80ms -> -40ms -> -16ms -> 0ms` 的 `u_r, v_r`、`r_norm`、准星角速度与靶标速度），**不复制**数百 KB 的原始 `.replay.json`（约 `~4,500 Tokens/局`）；
- **三档 (`L3` / `Tier3FullTrajectory`，单局深度显微镜)**：在二档基础上于 `replay_ai_digest` 中追加 **整局 10Hz（每 100ms）连续预投影靶面轨迹流 CSV**，本地 Agent 导出同步复制 `<stem>.replay.json` 125Hz 侧车（供 MCP `replay_start_sec` / `replay_end_sec` 拉取 <=10s 窗口的 125Hz 逐帧轨迹，约 `~12,000~25,000 Tokens/局`）。

`ac_brief.py --exported` 与 `kovaaks_mcp_server.py::read_telemetry_data` 均默认自动跟随每局 `export_replay_tier`（旧存档回退 `L2`），也可按需显式传 `--replay-tier` / `replay_tier` 临时覆盖。日常 `--exported --no-mark --compact` / MCP `summary_only=true` 只减少默认输出，不改变导出档位。显式切片或完整回放请求仍按可用证据返回。

原始 `.replay.json` 侧车底层结构：

- `scenario_name`：场景名（与主报告一致）。
- `session_start_utc_ms`：本局起始墙钟时间（Unix epoch 毫秒），用于与主报告对时。
- `duration_ms`：回放覆盖时长（毫秒，等于帧序列 `dt_ms` 累加值，已与 `.perf` 官方时长对齐）。
- `base_interval_ms`：基础采样间隔（默认 `8`，对应 125Hz）。
- `cam_origin_cm` / `cam_keys`: 相机世界坐标锚点（cm）与变化关键帧 `(t_offset_ms, [x, y, z])`；仅位移超过 2cm 时追加。
- `target_catalog`: 目标几何字典 `{ target_uid, collider_kind, radius_cm, half_height_cm }`，每局每几何版本仅存一条。
- `frames`: 帧体元组数组（量化定点 + 锚点增量 + 零阶保持），帧内只存相对位移。
- `events`: 离散射击/击杀事件流（精确到 500Hz 原始帧时间戳）。
- `is_truncated_window`: 超长局（> `MAX_REPLAY_FRAMES`）降级标记；为 `true` 时 GUI 只展示最近一段。

## 8. 兼容与回退口径（Task I/J 验收基线）

1. 旧 JSON 缺 `scenario_budget_sec` → 反序列化为 `0.0`，简报按「本局有效采集 `duration_sec`」展示，不推断预算。
2. 旧 JSON 缺 `primary_collider_kind` / `primary_target_aspect` → `0 / 0.0`；解算层在 `needs_geometry_fill` 时先用帧切片回溯，无法回溯且 `kind == 1 && aspect < 1.0` 时原地自愈为 `1.0 + aspect`。
3. 旧 JSON 缺 `tracking_density_grid` → `None`；UI 不绘制密度层，不补零造图。
4. 旧 JSON 缺 `replay_file` → 回放 Tab 显示「无回放数据」，不得回退到其他会话的侧车。

## 9. 声明式训练目标（按需）

目标独立保存在 `state/training_goals.json`；原 `state/coach_state.json` 的处方与文字目标仍兼容。用 `py training_goals.py capabilities` 查询实时支持的字段、单位、窗口、比较运算和示例，勿直接写入判定结果或提交可执行代码。MCP 自定义数据目录通过服务环境变量 `KOVAAKS_COACH_WORKSPACE` 指向实际 AI Coach 目录。进度由桌面 Rust 引擎在局间计算，MCP/CLI 只读最后一次判定；未计算为 null，不是零。历史、修改版本和达成证据均保留。
