# GUI、回放、灵敏度实验室与 AI Coach 分域技术契约（`docs/contracts/gui_and_coach.md`）

> **适用范围**：修改 `src/gui/`、`assets/ai_coach_template/`、`kovaaks_mcp_server.py` 时按需阅读。
> 本文档从根 [`AGENTS.md`](../../AGENTS.md) 拆出，**与 `AGENTS.md` 具有同等约束力**；本机路径统一使用 `%USERPROFILE%` / `<WorkspaceRoot>` / `<SteamLibrary>` 占位。

---

## 1. 桌面端结构、双模 UI 与回放页布局红线（原 `AGENTS.md` §2.4）

最左侧导航栏分派 6 个一级页面（`PrimaryNavPage`）；**7-Tab 遥测看板（含「回放」）只属于「历史记录」页**：

| 一级页面 | 入口 | 职责 |
| :--- | :--- | :--- |
| `Overview` | `pages/overview.rs::render_overview_page` | Bento 图表仪表盘（见第 2 节） |
| `Rating` | `pages/rating.rs::render_rating_page` | 应用内六维雷达 / 分项评分 / 手部紧张度（严禁写入导出 JSON） |
| `SensLab` | `sens_lab.rs::render_sens_lab_page` | 灵敏度教练 / 灵敏度实验室（见第 3 节） |
| `History` | `app.rs` + `history_shell.rs` + `tabs/*` | 顶部多局趋势（`history_trend.rs`）、右侧响应式控制抽屉、7-Tab 3D 遥测看板与官方局只读详情（`official_detail.rs`） |
| `AiCoach` | `coach_export.rs` | 独立双栏 AI 教练工作台（左侧可勾选对局边栏 + 右侧今日练习清单与导出工作区） |
| `Settings` | `app.rs::render_settings_page` + `settings.rs` | 数据目录 / AI Coach 工作区 / 启动方式 / 硬件档案 |

`History` 页 7 个 Tab（从左到右）：`Heatmap & Spatial`、`8-Way Polar`、`Reaction & Kinetics`、`Smoothness & Fatigue`、`Shot Timeline`、`Progression`、`回放 / Replay`（`replay_panel.rs`，2D/3D 双模）。原 `History` 内嵌第 8 项「AI 教练」Tab（`coach_panel.rs`）已移除，AI 教练能力现统一承载于独立一级页 `AiCoach`（`coach_export.rs`）与 `output/ai coach` Python 工作区。

- **统一专业 UI（简洁模式已下线，v2）**：全仓统一渲染完整 7-Tab 专业视图（`effective_ui_mode` 固定返回 `Professional`，旧 `telemetry_settings.json` 中的 `ui_mode` 字段静默兼容忽略），保留 `(?)` 悬浮注释；左侧一级导航支持折叠（`56px`）/展开（`164px`）及 `nav_icons.rs` 6 枚纯 `Painter` 线性图标；官方历史（`official_history.rs`）编译期与 `SessionSummaryEntry` 隔离，仅进入历史页（含可点击置灰 Tab 诚实降级与 `.perf` 局内曲线）及概览只读活跃提示条；右侧抽屉在中央逻辑宽 `< 680 pt` 时自动改为前景浮层，避免窄窗/`1.35x` 缩放下挤压画布。Rating 页五条张力信号（8-25Hz 震颤 / 点击瞬时牵拉 / 急停反弹张力 / 粘滞顿挫度 / 后半程紧绷累积）走 `glossary::tension_signal_help` 映射，文案以 v9 定稿为准。
- **i18n 参数顺序陷阱**：本仓库 `tr(lang, 中文, English)` —— **中文在前**。外部 Gemini 重构包里的 `theme.rs` 用的是相反顺序，直接套用会中英倒置。
- **光束口径两层判定（`src/gui/data.rs`）**：`is_beam_tick_session` **优先采信** `report.is_beam_tracking_session`（`#[serde(default)]`），旧 JSON 才回退「批采样签名 或 `shot_events >= 300` 且四段中位 `< 35 ms`」；`is_continuous_beam_tracking = tracking_analysis.applicable && is_beam_tick_session`。`StaticSwitchingVox` 这类光束转火没有 >300 ms 跟靶段（`applicable == false`），必须仍按「光束逐 tick」处理，否则会渲染合计约 **17 ms** 的伪反应漏斗。
- **全局 KPI 横幅**：`render_global_kpi_ribbon` 按 `KpiMetricMode`（`Click` / `BeamTracking` / `BeamSwitching`）分流第 4–6 卡，避免在光束会话下展示 `Initial On-Target 0%` 与点击牵拉空枪；第 7 卡为「准心移动速度 / Crosshair Speed」（平均 °/s 主数字 + 最高速度小字），宽度 `>= 980 px` 单行 7 列、否则 `4 + 3` 双行。顶部对局对比栏（`render_session_comparison_bar`）支持同项目任意局与一键 PB，7 卡底部显示极性着色差值，`展开全维对比` 展示 13 项 Δ/相对变化。
- **契约注意（改 GUI 必读）**：`TabSharedContext` 出现在 `pub trait TelemetryTab` 的方法签名中，**类型本身必须保持 `pub`**，只能把字段降为 `pub(crate)`；整体降为 `pub(crate)` 会触发 E0446（private type in public interface）。
- **构建提示**：需要覆盖更新 `target\release\kovaaks-telemetry.exe` 时，若 GUI 正在运行导致文件被占用，可直接执行 `Stop-Process -Name kovaaks-telemetry -Force -ErrorAction SilentlyContinue` 关闭程序后再构建；仅做临时门禁验证时也可使用 `CARGO_TARGET_DIR=target/gate-release`。
- **回放页布局红线（v1.3.6）**：回放页严禁在 `ScrollArea` 内使用 `TopBottomPanel::show_inside`（须用普通垂直 Frame 顺序排版）；窗口高度 `< 920 px` 时自动折叠顶部对比栏与 KPI 横幅为单行摘要；画布宽高比 `> 2.10` 时经 `fit_fpv_viewport_aspect` 居中按 16:9 裁出 3D FPV 视口防压扁。
- **历史页项目名唯一入口（2026-12-11）**：中央详情区顶部的当前项目标题**只允许**由 `history_shell.rs::render_scenario_trigger` 渲染（项目下拉列表、右侧抽屉行与 tooltip 除外，它们本就需要展示名称；标题式触发器：无底色无描边、hover 才出底色，右侧 `Painter` 手绘下三角，按行宽做像素级省略，hover 展示全名，点击展开项目列表）；`app.rs::render_session_header_bar` 与 `official_detail.rs::render_official_summary_header` 的**首行**不得再画场景名（首行只保留徽章与时间 / 时长；官方摘要下方仍保留分数与双轨 PB）。触发器调用点必须留在 `history_rows.is_empty()` 守卫**之外**，保证历史列表为空时页面仍有且只有一个项目名。左侧导航折叠键两态共用 `nav_icons.rs::nav_toggle_button`（同一枚手绘汉堡，`28×28` + 1px 描边 + 圆角 7），**禁止**再拆成「折叠 ☰ / 展开 «」两套分支。字体字形 `▾`(U+25BE) / `☰`(U+2630) 在本机字体链缺字（渲染成豆腐块），一律手绘。

### 退出与独立跟随

- Windows 登录启动的 `--monitor` 独立监听游戏，× 仅隐藏到托盘。Steam 的 `--launch %command%` 保留兼容，可能让 Steam 持续显示游戏正在运行。
- 完全退出、非跟随模式关窗和更新重启共用 `Shutdown`。先通知采集线程收尾，窗口保持响应，500 ms 后仍未完成时才在可见窗口提示。10 秒总上限从第一次请求起算，重复关窗不延长。无待配对帧窗时仍做最后一次扫描，已发现的成绩仍等待配套文件。

### 1.1 GUI 排版、对比度、状态收敛与防技术债细则（2026-12-11）

1. **历史页选中态单一收敛**：任何改变 `history_rows` 的入口（`apply_new_data_save_dir`、AI 教练 / 存储清理删局、切换游戏目录、切换官方历史开关、官方扫描回包）一律经 `rebuild_history_rows -> app.rs::reconcile_history_selection` 校验「`selected_run_id` / `active_scenario_key` / `current_report` / `current_replay`」一致性；空列表整体清零，**禁止**绕过 `select_history_run` 直接 `load_session` 或各处手写局部回退。
2. **实心底对比色与测试隔离**：禁止在 `palette::accent()` / 语义色实心底上写死 `Color32::WHITE` 或手写经验 luma；统一调用 `theme.rs::palette::contrast_text_on(bg)` / `on_accent_text()`（WCAG 2.1 相对亮度）；单测只测纯函数 `contrast_text_on`，**严禁**调 `palette::install` 引发并行测试竞态。
3. **窄窗与 `1.35x` 缩放排版细则**：
   - 手绘标题 / 预设卡（`render_scenario_trigger`、设置页配色卡）严禁无宽度限制的 `layout_no_wrap` / `painter.text` 溢出或压住右侧三角 / 徽章；必须按 `ui.available_width()` 预留右侧元素空间做像素省略或 `with_clip_rect` + 全文 tooltip。
   - 含长胶囊的页头（如 SensLab）用 `horizontal_wrapped` 而非不换行 `horizontal`。
   - egui 0.28 的 `horizontal_wrapped` 中，`ui.available_width()` 返回整行宽度，当前行剩余宽度须读 `ui.available_size_before_wrap().x`。空间充足时才用 `Layout::right_to_left`；不足时**严禁**用 `ui.allocate_space(Vec2::new(avail, 0.0))` 后接 `Layout::right_to_left`，前者不会换行，后者会反向画回当前行覆盖左侧控件。应退回普通从左到右的控件，让父布局按控件或整组所需宽度自然换行（亦严禁在非 `Grid` 场景调 `ui.end_row()`）。
   - 下拉弹窗须区分「暂无历史 / 扫描中 / 无匹配」三态且支持 `Escape` 关闭；手绘可点击控件须同时处理 `hovered()` 与 `has_focus()`；导航两态角标统一走 `nav_icons::badge_label`（`999+` 封顶），折叠态状态点 tooltip 须带状态与诊断摘要。
4. **单源常量、公共原语与测试/生产同源**：
   - 导航栏宽度统一引用 `nav_icons::{NAV_WIDTH_EXPANDED, NAV_WIDTH_COLLAPSED}`（禁硬编码 `172.0` / `164.0`）。
   - 1px 横向 / 面板边缘发丝线统一调 `widgets::{hairline_h, paint_panel_edge_hairline}`，禁手写 `max_rect().expand2(...)` 重复写死 `inner_margin`。
   - 严禁保留 `#[cfg(test)]` 分叉助手或 `#[cfg_attr(not(test), allow(dead_code))]` 僵尸 UI 函数；升级组件须同步 `screenshot_gallery.rs`；无头文本断言须检查 `rect.intersect(clip).is_positive()` 防裁切假绿；`#[cfg(test)] mod tests` 须保持在文件末尾。

### 1.2 历史页同项目多局趋势图契约（2026-12-15）

入口：`History` 页顶部常驻趋势卡（`history_trend.rs::render_trend_strip`），X 轴按对局时间升序、Y 轴 `分数 / 命中率 / TTK` 三选一，叠两条 PB 虚线参考，节点可点选跳局详情。

- **日期范围两段**：`30天 / 全部`，默认 `All`（`HistoryTrendDateRange`）。30 天口径为**本地自然日闭区间** `[today-29, today]`，日期换算只走 `pages::{parse_ymd_days, today_days_local}`。**严禁恢复 `MAX_TREND_POINTS = 60` 硬截断**——`All` 口径下同项目全部历史必须进场。
- **密度分档**：`density_tier(plot_width, point_count)` 按单点平均间距判定 `Sparse(≥10pt) / Medium(4–10pt) / Dense(<4pt)`；`is_dense_all_pb_only`（仅 `All` + `Dense`）下常态只保留 PB 节点，选中与悬停态仍须强制显现完整来源形态。改动阈值须同步 `density_tier` 单测。
- **滚动均值辅助线**：`rolling_mean` 用 `f64` 前缀和 O(n)，半窗 `Dense = max(len/28, 5)`、`Medium/Sparse = 3`。颜色由 `ma_guide_color(accent)` 决定：默认亮橙，用户主强调色偏暖橙/黄时自动切亮青，**禁止写死单色**。
- **PB 金点**：`compute_pb_markers` 仅作用于分数轴；全历史 PB 严格按 `dual_pb.all_history_pb.run_id` 精确匹配（禁近似分差回退、禁空值封顶）；历次新高仅在 `All` 且可绘局数 `> 25` 时启用，排除 `is_synthetic`，跳过前 15 局热身期。
- **空态分流**：30 天无记录 → 「近 30 天内暂无记录，可切换「全部」…」；有局但缺当前指标 → 「近 30 天的记录缺少当前指标…」，两态不得合并成同一句话。
- **回归**：`history_trend.rs` 文件末尾 `#[cfg(test)] mod tests` 覆盖日期窗口、密度分档、PB 打点、均值边界、悬停命中与无头渲染；窄宽页头图例不得重叠或断行。

---

## 2. 概览页 Bento 布局与日期/日历契约（原 `AGENTS.md` §2.5）

概览页自上而下 5 段，均在 `overview_bento_scroll` 垂直滚动区内：

1. **3 张微卡片横排**（各 `104 px`）：连续训练与时长 / 上次训练 / 表现。宽度 < `560 px` 时竖排。
2. **两张 `300 px` 等高模块卡**（宽度 ≥ `680 px` 并排，否则竖排）：
   - **最近训练项目统计图**：横向条形，范围胶囊 `一天 / 一周 / 一个月 / 自定义`（默认「一周」），指标胶囊 `局数 / 时长 / 均分`；自定义为两个 `YYYY-MM-DD` 输入框，非法标红并安全回退近 7 天，起止倒置自动交换；超行数合并末尾「其他 N 项」；点条形跳该项目最新一局。
   - **本月训练日历**：7 列周一首排热力网格，`‹ ›` 翻月 + 「回到本月」；点有训练的格子跳当天最新一局。
3. **最近分数 Catmull-Rom 样条**（`176 px`，同场景最近 14 局）。
4. 灵敏度摘要 + 导出 HTML / AI 教练 / 评分 / 设置按钮通栏。
5. **底部双大图**（各 `310 px`）：表现-灵敏度散点 + 会话场景构成甜甜圈。

**已删除**：原「会话和游戏时长」微卡片与「会话进度」甜甜圈；采集器状态与 Hz 现由左侧导航栏 `render_collector_status_badge` 独家承担，`render_overview_page` 不再接收 `status / mem_hz / raw_hz`。

- **定高卡片契约**：`bento_card(ui, height, contents)` **必须用 `allocate_ui_with_layout` 显式分配固定高度**，不能只设 `set_min_height`——`Layout::bottom_up` 会吃掉剩余高度，在 `ui.columns` 中只设 min_height 会把微卡片撑到 **872 px**（实测）。内层 Frame 再 `set_min_height(height - 24.0)`（扣除上下各 12 px `inner_margin`）；卡片内画布高度一律由 `ui.available_height()` 推导并 `clamp`，不要写死。
- **回归守卫**：`pages::overview::tests::test_overview_bento_cards_keep_fixed_heights` 断言所有卡片高度 ≤ `320 px` 且两张模块卡等高，**不要删这条测试**。
- **自然日键统一走本地时区（底层去重/排序走 UTC `epoch_ms`）**：`SessionSummaryEntry::date_day` 与 `HistoryRunRow::date_day` 均由 `format_epoch_ms_short_local` / `format_epoch_ms_date_local` 生成，日历「今天」、统计图范围、`runs_per_day` 全部用 `today_days_local()` 的本地自然日，与历史记录日期筛选、连续训练天数及 `sessions/YYYY-MM-DD/` 归档目录完全一致；跨源去重与排序底层统一走 UTC `epoch_ms`。
- **日期工具**：`parse_ymd_days`（`"YYYY-MM-DD"` → 自 1970-01-01 连续天数）与 `civil_from_days` / `format_day_key` 严格互逆；`weekday_mon0` 以周一为 0。
- **日历配色**：`goal_cell_color(runs, goal)` —— 无训练 `BG_CARD_ALT` 灰；`0 < ratio < 1` 由 `rgb(62,66,78)` 线性插值到 `ORANGE`；`ratio >= 1` 为 `GREEN`。今天描 `BORDER_ACCENT` 青边，未来日只留暗轮廓。日期数字随底色取 `TEXT_DARK`（ratio ≥ 0.6）/ `TEXT_PRIMARY` / `TEXT_MUTED`；当日局数走独立常量 `CALENDAR_COUNT_CHIP`（`from_rgba_premultiplied(8,9,11,175)`）+ `CALENDAR_COUNT_TEXT`（`palette::CYAN`），保证四种底上亮度差均 > 95。**`Color32::from_rgba_unmultiplied` 在锁定 egui 版本里不是 const fn**。
- **每日目标局数持久化**：`AppSettings.daily_goal_runs: u32`（`#[serde(default)]`，`0` = 未设置），经 `effective_daily_goal_runs()` 回退 20 并钳制 `1..=200`，落盘 `telemetry_settings.json`。UI 改动置 `PageNavActions.daily_goal_changed`，由 `app.rs::apply_page_nav_actions` 写盘——**页面函数不直接碰设置文件**。

---

### 2.1 本地评分与跨局统计

- 使用同一个点射、连续跟靶、光束转火分类；全周期跨多类时单独标识混合。无样本的维度不参与加权，页面明示有效维度，不把缺测当作 0 分或短板。评分为内部启发式，不是玩家百分位。
- 同场景汇总按各指标的有效样本加权，命中率每局优先使用该局的官方成对计数，否则使用可用的遥测成对计数。实时评分和对比卡共用平滑度定义；点击牵拉频率按有效点击归一化，不因累计局数上涨。历史原始指标不回写。

## 3. 灵敏度教练与灵敏度实验室（原 `AGENTS.md` §2.6）

- **页面与状态**：`SensLab` 为第 5 个一级页面；`app.rs` 只持有 `SensLabState` 与设置同步（`apply_live_sensitivity` 在设置自动读取、会话切换、页面切换时刷新 DPI/比例/基准值），全部渲染与算法在 `src/gui/sens_lab.rs`（约 3100 行）。**零新增第三方依赖**，拟合/矩阵求解全部纯 `std`。
- **采集来源**：自动读取时，「填入当前」和计算器只更新实验基准；复制数值后由玩家在游戏内应用，下局继续按实测档位归桶。已有显式手动覆盖时，编辑可同步到设置；做多档实验前请在设置页恢复自动读取。同步 AI Coach 档案不得把只读实测值写回为手动采集值。
- **快照字段**：`SensitivityMeta`（`session_meta.sensitivity`）含 `empirical_cm_per_360` / `empirical_yaw_r2` / `accel_suspected` / `mid_run_changed`（均 `#[serde(default)]`，旧 JSON 零破坏）。`main.rs::save_session_report_json` 结算前重新只读探测 `PrimaryUserSettings.json` / `weaponsettings.ini`；局初/局末 `cm/360°` 偏差 `> 0.05` 即 `mid_run_changed = true`，该局从分桶拟合剔除。
- **Yaw 回归**：`estimate_empirical_yaw_from_frames` 用 4 帧（约 8 ms）窗口聚合 1000 Hz `mouse_dx` 与 500 Hz `ΔYaw`，仅保留同号样本；`R² < 0.94` 且样本 ≥ 80 对时置 `accel_suspected`（提示 RawAccel / 指针精度干扰）。
- **比例换算**：`SensScale::ALL_SELECTABLE` 共 35 个独立比例（严格对齐 KovaaK's 官方 `FovSensConfig.json` 含 `Sens` 字段的全部比例，含 `CountsPer360` 与 `Quake Champions` / `Reflex Arena` / `Battalion 1944` / `UE4` / `Gundam Evolution` / `Roblox` / `Roblox Arsenal` 等），`to_cm_per_360` / `from_cm_per_360` 双向误差 < `1e-4`。仿射比例（`BattlefieldV` / `Battlefield6` / `Gta5`）与 FOV 联动比例（`Pubg` / `Splitgate` / `Paladins`）走 `compute_cm_per_360_with_fov` 与 `SensScale::default_fov`（PUBG 90 / Splitgate 103 / Paladins 100），`AppSettings::fov_deg`（`#[serde(default)]`，`60..=140`）为用户 FOV 覆盖；`allows_zero_sens` 的比例（`BattlefieldV` / `Battlefield6` / `Gta5` / `Pubg`）允许 0 灵敏度，`resolve_effective_sensitivity_meta` 与 `weaponsettings.ini` / `PrimaryUserSettings.json` 解析均须保留合法的 0。手动设置以 `AppSettings::manual_sens_is_zero`（`#[serde(default)]`）区分显式填 0 与自动读取。旧设置缺少该标记且水平灵敏度为 0 时，保持自动读取。
- **分桶与拟合门禁**：按物理 `cm/360°` 在 `±0.35` 内聚类，同桶有多局时剔除最早一局热身。至少 3 个来自同一场景、有相同类型证据的档位（每档至少 2 局有效计分）、实测数据存在唯一内部谷底，才在 `ln(cm/360°)` 做加权二次回归。拟合谷底必须位于实测最低档的左右相邻档之间，不得外推。绿色区为实测邻档之间的复测范围，不是统计置信区间。证据不足只给复测方向；不是最优档。分角度增益按有观测的局等权汇总。
- **双层隔离铁律**：Layer 1（应用内）可展示 `L(S)` 曲线、拟合参考、实测档位覆盖与分角度增益，**永不进入导出 JSON**；Layer 2（`build_objective_ai_sensitivity_packet`）只输出分档 6 维客观中位数、分角度段增益、实测 `R²`、硬件档案、当前基准 `cm/360°`、八方向最弱象限与 5 条强制因果排查指令。`test_objective_ai_packet_contains_zero_subjective_recommendations` 断言禁止出现 `FittedSweetSpot` / `optimal_cm_per_360` / `kinematic_loss` / `overall_score` 等字样。导出落盘 `<ai_coach_dir>/web_exports/sens_audit_<ts>.md` 并复制到剪贴板。
- **外部 AI Coach**：`ac_brief.py --sens-audit`（Python 3.8 兼容）按 `cm/360° ±0.35` 聚类输出纯客观对照表，跳过 `mid_run_changed` 局，同档 ≥ 2 局剔除首局热身。`assets/ai_coach_template/ac_brief.py` 为随包模板，需与工作区副本保持同步。
- **工作区脚本**：`recorder.py` 内置 `MemorySyncScheduler`（静默防抖 `120 s` + 最小间隔 `300 s` + `.sync_memory.lock` 互斥，支持 `--no-auto-sync`）；`ac_brief.py` 的 `4b` 节区分本局实机 3D、RawInput 回填降级和无可用的本局空间数据，并将偏心象限、点击前牵拉与跟靶速度增益并入第 4 节观察项。
- **AI Coach 工作区位置**：自 2026-11-29 起为 `<仓库>/output/ai coach`；`<WorkspaceRoot>\AI Coach` 已废弃，勿再修改。

---

## 4. AI 教练账本、复盘水位线与侧车可用性契约（原 `AGENTS.md` §2.9）

- **两套口径不可互相断言**：GUI「AI 教练」页只统计 `output/sessions/` 下的遥测主 JSON（本机 134 局）；`ac_brief.py --status` 统计全源统一对局（`kovaak_csv` + `refleks` + `ac_run` + `native`，本机 1986 局）。前者显示「全部已分析」与后者报「N 局未分析」可以同时成立，**禁止用其中一个去否定另一个**。
- **`exported` 以磁盘为准，`analyzed` 是持久历史**：`load_coach_state` 加载时用 `exported_sessions/` 实际文件反向剔除账本中副本已消失的 `exported` 条目（键 / `exported_rel_path` / 纯文件名任一命中即保留）；`analyzed` **不参与对账**——存储页「清空导出与简报」只删文件、保留 `state/`，因此已分析标记不会被撤销，受影响的局也不会被「一键导出未导出」重导（`collect_unexported_and_unanalyzed` 语义是「未导出**且**未分析」）。
- **删除顺序**：只清理可识别的遥测报告/回放；在教练页逐局删除时，主报告没有成功删除，不得移除关联回放、导出副本或该局账本。
- **回写必须同时推进水位线**：任何把 Route 3 会话标记为已分析的路径，除写 `state/coach_state.json` 外还要推进 `.state.json` 的 `last_analyzed_ts`（`mark_analyzed_state`）。首次写入时把升级前水位冻结为 `legacy_analyzed_through_ms`；此后 `--status` / `--new` 共用 `pending_runs`，依据完整 `history_keys` 和 `route3_reviewed_starts`（同场景 ±4 秒内唯一候选）排除已复盘局，禁止按最新时间跳过中间未分析局。
- **统一简报的数据归属**：仅将规范化场景名完全一致、开始时间相差不超过 4 秒且双向唯一的遥测归入本局；不以相似名称或文件修改时间代替局标识。不确定时不借用其他对局，也不把相应遥测写成已分析。
- **侧车不可事后重建**：`.replay.json` 自 `efa7deb`（2026-11-29 21:10）起才在导出期生成，首个文件写于 11-29 22:43；此前对局的主 JSON 不含逐帧数组，**无法补造完整回放**。导出侧仅 `L3` 复制侧车，`L1` / `L2` 不复制并清理目标目录残留侧车（`coach_export.rs` 侧车策略），因此 `exported_sessions/` 默认不含侧车属预期行为，不要当成缺陷去"修"。L3 只导出可播放、版本有效且场景和归一化起点均等于本局的回放，只写已知回放字段；同名不等于同局。
- **模板双写现状**：`assets/ai_coach_template/ac_brief.py` 与 `output/ai coach/ac_brief.py` 已在 v1.3.7 同步一致；后续修改任一份须同步双写（`AGENTS.md` §1.8 第 6 条）并复核哈希与 `py_compile`。
