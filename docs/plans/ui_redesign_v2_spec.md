# KovaaK's Telemetry UI 重构与官方历史记录整合开发规格书（v2 终审定稿）

> **基准版本**: `v1.3.9+`（Rust / `eframe 0.28` / `egui`）  
> **前置审查**: 已由 Antigravity + Codex GPT (`gpt-6.2-astra`) 完成全仓只读架构与技术债审查，并由项目负责人拍板 4 项产品裁决。  
> **核心铁律**: **严禁增加后续维护难度**；类型隔离、单一能力矩阵、单一选局事务、零新增 crate 依赖、零污染导出/删除链。

---

## 0. 已锁定的 4 项架构裁决（取代原 v1 规格书冲突条款）

1. **历史页保留完整 7 Tab + 下线「简洁模式」**：
   - 彻底移除 `AppUiMode::Simple` 分支，全仓统一为专业完整视图，消除双密度维护债；`telemetry_settings.json` 中的旧 `ui_mode` 字段静默兼容忽略，保证老配置零报错加载。
   - 历史页保留全部 7 个遥测 Tab（`热力图 & 结论`、`八方向雷达`、`反应 & 动力学`、`平滑 & 疲劳`、`逐发时序`、`历史进化`、`回放`），并保留同项目任意局/PB 对比、7 卡 KPI、13 项全维对比与双局同步回放。
2. **官方历史与 AI 教练严格隔离（编译期防误用）**：
   - 首版官方历史（`.perf` / `Stats.csv`）**仅用于历史页与概览展示**，**严禁**进入 `Rating`、`SensLab`、`coach_export.rs` 导出/账本及 `delete_sessions_from_ai_coach` 删除链。
   - 侧边栏 AI 教练图标角标保持现有 `count_pending_unexported`（待导出且未分析的本地遥测局数）；工作台内部另行展示当前已勾选数量。
   - 保持 `L1/L2` 批量 + `L3` 单局确认 + 本地 Agent / 网页 AI 双通道 + MD/TXT/JSON/CSV 四格式。
3. **评分页 & 灵敏度页首期只做视觉布局升级，预留二期算法接口**：
   - 首期沿用现有 6 维评分与二次拟合算法（严守 `<3` 档 `LowConfidenceSingleOrPair` 与非凸保护、以及 `SensLab` 双层客观隔离）。
   - 将渲染视图层与算法计算层解耦，预留只读 `ViewModel`（如 `SensHeroViewModel` + `CategoryBestSlot` 占位），供后续独立算法包无缝接入「新 6 类跨场景能力模型 + 三大类最佳灵敏度」，无需推倒重写 UI。
4. **时区与自然日统一口径**：
   - **底层存储、排序与跨源去重**：统一使用 **UTC Unix 毫秒时间戳（`epoch_ms`）**。
   - **前端展示、日历格子与连续训练天数**：统一使用 **本地自然日（Local Calendar Day）**，与现行 Rust 实现（`format_epoch_ms_short_local`、`today_days_local`、`sessions/YYYY-MM-DD/`）完全一致；合入主线时同步修正 `docs/contracts/gui_and_coach.md` 中的过期 UTC 描述。

---

## 1. 总体布局与导航壳层

### 1.1 左侧一级导航栏（折叠 / 展开双态）
- 支持**折叠态（`56px`，仅图标 + Hover Tooltip）**与**展开态（`172px`，图标 + 中文/英文标签）**，持久化至 `AppSettings.nav_collapsed`。
- 顶部保留折叠按钮与采集状态指示：
  - 折叠态：仅显示状态色点 + Hover 悬浮提示（包含 4 态、Mem/Raw Hz、采集诊断或保存失败告警）；若存在异常告警，点击色点/告警标记可直接跳转设置页。
  - 展开态：保留紧凑状态胶囊 + 异常诊断跳转 + 保存失败红字提示，去除旧版底部冗余的「简洁/专业」模式切换。
- AI 教练角标：折叠态渲染在右上角独立胶囊（蓝色底白字 + `BG_PANEL` 描边，支持 1~3 位数不遮挡图标）；展开态靠右静态排布；数字来自 `count_pending_unexported`。

### 1.2 6 枚线性矢量图标（纯 `egui::Painter`）
- **零外部 SVG 依赖**（严禁修改 `Cargo.toml`/`Cargo.lock`）：在独立模块 `src/gui/nav_icons.rs` 中以 `egui::Painter` 将 `24×24` viewBox 坐标按比例映射至目标矩形绘制，`stroke_width` 随缩放按比例计算、圆头圆角语义。
- 6 个页面顺序与图标：`1B` 历史记录（回溯曲线）、`2C` 概览（训练日历）、`3I` 评分（分项领奖柱）、`4B` 灵敏度教练（鼠标 DPI）、`5A` AI 教练（双星火花）、`6B` 设置（置底六边螺母）。

### 1.3 色彩规范
- 严格沿用 `src/gui/theme.rs` 中的 `BG_ROOT` / `BG_PANEL` / `BG_CARD` / `BG_CARD_ALT`、`palette::accent()`、`palette::tint()` 与 `RichTextExt::bold()`。

---

## 2. 官方历史整合与“诚实降级”规范（类型隔离 + 能力矩阵）

### 2.1 类型级隔离与数据源
- `SessionSummaryEntry`（`src/gui/data.rs`）**保持本地遥测专用，严禁塞入官方历史记录**。
- 新建独立只读模型（`src/gui/official_history.rs`）：
  - `RunId`: `Telemetry(PathBuf)` | `Official(String)`（官方以归一化 stem 为稳定键）。
  - `DisplaySourceBadge`（5 态诚实标识，主标签统一为 `完整` / `局部` / `回填` / `官方`）：
    1. `Complete`：实心绿/主题点 `●` + `完整`（完整 3D 遥测）
    2. `IncompleteTelemetry`：半实心/琥珀点 + `完整(缺帧)`（存在缺帧或对账不一致）
    3. `RawInputBackfill`：特殊标识 + `仅输入回填`（无 3D 靶面落点）
    4. `OfficialPerf`：空心环 `○` + `官方`（含 `.perf` 逐秒事件）
    5. `OfficialCsv`：空心环 `○` + `官方`（仅 `Stats.csv` 汇总）
  - `RunEvidence`: 记录同一局关联的 `telemetry_path`、`perf_path`、`csv_path`、`has_replay_sidecar`。
  - `RunCapabilities`: 单一真源能力矩阵，集中决定 `summary` / `perf_curve` / `diagnostics_3d` / `timeline_inspector` / `replay_3d` / `compare` 的可用性与 `FeatureUnavailableReason`。

### 2.2 强弱分级去重与后台增量索引
- **强关联优先**：计算官方文件 `stem` 的 `sha256(stem)[..20]`（与 `src/main.rs` 命名一致），匹配本地遥测文件名中的 `_{tag20}_` 且 `normalize_scenario_key` 一致时，直接合并为同一局并挂载 `perf_path`/`csv_path`。
- **弱容差唯一 1:1 兜底**：仅对未强匹配的遗留记录，按 `(normalize_scenario_key, |Δepoch_ms| <= 15_000, |Δscore| <= 0.5)` 做唯一 1:1 配对；若出现一对多/多对多歧义，**保留独立记录不强行吞并**。
- **独立后台增量扫描**：禁止复用 `PerfWatcher` 状态机。`OfficialHistoryManager` 在后台线程扫描 `performances/` 与 `stats/`，按 `(PathBuf, file_len, mtime_secs)` 做增量缓存，切目录或关闭开关时通过 `generation` 丢弃过期结果；单个坏文件/写锁文件跳过不阻塞全列表。
- **`.perf` 逐秒曲线按需加载**：共享 `perf_watcher.rs` 底层 `parse_perf_proto_detailed`（严格 `time_scale` 还原与溢出错检），仅在选中单局时按需解码并进 24 条目 LRU 缓存，不修改 `OfficialPerfSummary` 冻结字段。

### 2.3 双轨 PB 与诚实降级
- **双轨 PB（`DualPbSummary`）**：
  - `全历史 PB`：排除 `is_empty_run` 与 `is_synthetic`，覆盖全部来源最高分（同分按较新时间优先）。
  - `完整 PB`：仅统计 `DisplaySourceBadge::Complete`，确保用户不会把不可回放的官方高分局误认为可回放局，也不会以为高分被吞掉。
- **诚实降级（Zero Fabrication）**：
  - 选中官方局时，先原子清空 `current_report`、`current_replay`、`compare_*`、`history_verdict`、`selected_shot_id`，绝不残留上一局热图或回放。
  - 纯遥测 Tab 保持原位不变形，使用**自定义低对比可点击样式**（**严禁**使用 `ui.add_enabled(false, ...)` 导致无法点击），点击后显示克制降级说明卡，附带 **`返回局内曲线` / `返回单局摘要`** 与 **`跳到本项目最近完整局`**（若存在 `Complete` 局）按钮。

---

## 3. 六大页面布局与响应式断点

### 3.1 历史记录页（`src/gui/history_shell.rs` + `app.rs` + `tabs/*`）
- **响应式双栏**：仅当中央可用逻辑宽度 `>= 680 pt` 时常驻右侧控制抽屉（约 `310–330px`）；在窄窗或 `1.35x` 字体缩放下自动折叠为顶栏可切换抽屉，确保 3D 回放与热力图不被压扁。
- **左主画布顶部**：可点击场景标题弹窗（按最近游玩排序 + 即时搜索 + 局数/PB/来源分布）+ 精简控制条（`趋势含官方历史` / `仅完整遥测趋势` + 指标芯片 `分数`/`命中率`/`TTK`，其中仅分数轴画金色 PB 参考线）。
- **左主画布上半区**：多局趋势图（实心点 `●` = 完整，空心环 `○` = 官方，点击节点调用统一 `select_history_run(RunId)`）。
- **左主画布下半区**：
  - 本地遥测局：保留现有完整 7 Tab、同项目对比栏、7 卡 KPI、13 项对比与双局回放，并支持在详情区查看关联 `.perf` 局内曲线；支持展开/收起上半区趋势图。
  - 官方局：诚实摘要条 + `局内曲线`（实际有效时长标轴，支持变速）或 `Stats.csv` 无曲线提示 + 可点击置灰的 7 Tab 降级说明卡。
- **右侧栏**：3 列 KPI（`全历史 PB` + `完整 PB` 副行、`平均分数`、`平均命中率`）、`全部最近（时间流）` ↔ `仅看本项目`、来源胶囊（`全部` / `● 仅完整` / `○ 仅官方`）、搜索框、手风琴列表。

### 3.2–3.6 其余 5 页与旧功能迁移对照表

| 页面 | 现有核心能力（必须保留） | 本期改动边界 | 二期预留 |
| :--- | :--- | :--- | :--- |
| **概览 (`overview.rs`)** | 5 段 Bento（3 微卡 + 双 `300px` 等高卡 + 14 局样条 + 摘要操作条 + 散点/构成双大图）、本地日训练日历、每日目标、HTML 导出 | 视觉层级微调；`bento_card` 双 `300px` 定高测试与日期点击跳局必须保持通过；可叠加官方局只读活跃统计 | — |
| **能力评分 (`rating.rs`)** | 单局/周期/项目筛选、5 条手部张力信号、10 段走势、灵敏度参考、跨页跳回放/时序 | 仅调整双栏视觉布局与 `仅完整采集局参与评估` 标签；禁改评分权重 | 预留 `ViewModel` 接新 6 类模型 |
| **灵敏度 (`sens_lab.rs`)** | 5 档交错向导、21 游戏比例、去热身、局中改敏剔除、Yaw 校准、支点告警、客观包导出 | 结论前置 Hero 卡（低置信 `<3` 档与非凸严守诚实文案）+ 预留 `SensHeroViewModel` / `CategoryBestSlot` | 接三大类分项最佳灵敏度 |
| **AI 教练 (`coach_export.rs`)** | 双通道（本地 Agent / 网页 AI）、MD/TXT/JSON/CSV 四格式、L1/L2 批量 + L3 单局确认、账本对账 | 视觉/间距梳理；严禁混入官方局、严禁放开批量 L3 | — |
| **设置 (`app.rs` + `settings.rs`)** | 语言、字体缩放、主题色、KovaaK's 目录、跟随游戏启动/托盘/热键、硬件与握法档案、保存目录迁移与 AI 工作区初始化、更新器 | 按 4 组居中排版（最大宽 `760px`），**移除简洁/专业开关**，新增 `include_official_history` 开关；禁删任何现有设置项；**不做系统级全局热键** | — |

---

## 4. 工程红线与合并验收标准

1. `tr(lang, 中文, English)` 中文在前。
2. `AppSettings` 新增字段必带 `#[serde(default)]`；`OfficialPerfSummary` / `AiCoachSessionReport` 冻结字段零破坏。
3. 同一局在列表、趋势图、PB、日历中计数一致，无重复或误吞。
4. 官方局编译期与运行期均不可进入 AI 教练导出列表、账本或 `delete_sessions_from_ai_coach`。
5. 旧 7 Tab、同项目对比、双局回放、Bento 定高、SensLab 客观隔离、窄窗（`< 920px` / `900×760`）+ `1.35x` 字体缩放全绿。
6. 门禁命令：`cargo test`、`cargo build --release --bin kovaaks-telemetry`（0 警告）、`cargo build --release --bin dump-inspector`（0 警告）。
