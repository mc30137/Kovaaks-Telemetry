# UI 重构与官方历史整合 —— B1–B7 性价比模型分包派工单

> **使用方式**：每个任务包均已锁定**文件白名单**、**禁止触碰区**、**复用接口**与**验收门禁**，可直接复制给性价比模型在**仓库外独立 `git worktree`** 中执行。  
> **前置依赖**：
> - **A2 + A3 已完成**后，所有 B1–B7 包均可启动（其中 **B1、B2、B5** 也可提前并行）。
> - **严禁**任何子包修改 `Cargo.toml`、`Cargo.lock`、`src/types.rs` 冻结字段、`src/collector/perf_watcher.rs` 的 `PerfWatcher` 实时状态机、或 `src/gui/coach_export.rs` 的删除/账本逻辑。

---

## 通用环境约束（所有派工单必附）

1. 在仓库外独立 `git worktree` 中工作，禁止在主工作树执行 `git checkout`。
2. Windows PowerShell 5.1：禁止使用 `&&` 或 `||`；执行 `cargo` 前先 `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"`。
3. 所有文案使用 `tr(lang, 中文, English)`（**中文在前**）；`#[serde(default)]` 保护所有新增配置字段；半透明用 `palette::tint()`，粗体用 `.bold()`。
4. 严禁修改 `Cargo.toml` / `Cargo.lock`；严禁把 `&mut KovaaksCoachApp` 传入子视图。

---

## 包 B1：6 枚线性导航矢量图标（可立即并行）

- **目标**：创建 `src/gui/nav_icons.rs`，用纯 `egui::Painter` 按 `24×24` viewBox 坐标绘制 6 枚线性图标（`1B` 历史、`2C` 概览、`3I` 评分、`4B` 灵敏度、`5A` AI 教练、`6B` 设置），供折叠态（`56px`）与展开态（`172px`）导航栏使用。
- **允许修改的文件**：
  - 新建 `src/gui/nav_icons.rs`
  - `src/gui/mod.rs`（仅加 `pub(crate) mod nav_icons;`）
  - `src/gui/app.rs`（仅在 `render_primary_nav_rail` 内调用新图标绘制，**禁止改动页面路由/历史状态**）
- **禁止触碰**：`Cargo.toml`、`coach_export.rs`、`official_history.rs`、`pages/`。
- **验收标准**：
  1. 6 枚图标在 `19×19` 逻辑 rect 内居中、圆头圆角语义、颜色跟随选中态/未选中态与 `palette::accent()`。
  2. 折叠态下 AI 教练右上角胶囊角标（支持 `1`~`999`）不遮挡 `5A` 图标。
  3. `cargo test --lib nav_icons`、`cargo test --lib screenshot_gallery` 与 `cargo build --release --bin kovaaks-telemetry` 零警告通过。

---

## 包 B2：官方历史去重与 `.perf`/CSV 边界测试夹具（可随 A2 并行）

- **目标**：在 `tests/` 或 `src/gui/official_history.rs` 单元测试中补全覆盖全边界的自动化测试夹具。
- **允许修改的文件**：
  - 新建 `tests/official_history_tests.rs`（或仅扩展测试模块，**禁止为过测试而放松 parser 校验**）
- **必须覆盖的测试场景**：
  1. 强匹配：`sha256(stem)[..20]` 命中本地遥测文件名时合并挂载 `perf_path`/`csv_path`，列表不重复。
  2. 弱匹配边界：`±15s` 与 `±0.5` 分边界内唯一 1:1 合并；超界不合并；同项目短局同分多候选（歧义）保留独立不误吞。
  3. 排序稳定性：不同扫描输入顺序产生完全一致的 `epoch_ms DESC, score DESC, id ASC` 结果。
  4. `parse_perf_protobuf_with_timeline`：正常 60s 局、`0.75` SlowMo 变速局、零开火秒 `accuracy_pct == None`、损坏文件返回 `Err` 不 panic。
  5. 非 UTF-8 `Stats.csv` 与无 `.perf` 伴随的纯 CSV 记录解析，及热刷新未变更文件 `decoded_files == 0`。
- **验收标准**：`cargo test --test official_history_tests`（或对应单测）全部通过。

---

## 包 B3a：历史页多局趋势图精修（需等待 A3 合入后）

- **目标**：精修 `src/gui/history_shell.rs` 中的多局趋势图画布（或拆出 `src/gui/history_trend.rs`），提升视觉表现与交互细节。
- **允许修改的文件**：
  - 新建 `src/gui/history_trend.rs`（若从 `history_shell.rs` 拆出），并在 `src/gui/history_shell.rs` 接线。
- **禁止触碰**：`app.rs`、`official_history.rs`（只读消费 `&[HistoryRunRow]` 与 `&DualPbSummary`，返回 `Option<RunId>`）、`data.rs`、`coach_export.rs`。
- **约束与验收**：
  1. 严禁在趋势图内自行重新去重、读磁盘或计算第二套 PB。
  2. 实心点 `●` = `Complete`，空心环 `○` = `OfficialPerf`/`OfficialCsv`；仅在「分数」指标轴绘制金色 `全历史 PB` 与副标 `完整 PB` 参考线。
  3. 支持悬停提示（时间、来源、分数/命中率/TTK）与点击节点触发 `SelectRun(RunId)`。
  4. 缺值样本（如官方局无 TTK）断线跳过，不画假零值。

---

## 包 B3b：历史页右侧控制抽屉精修（需等待 A3 合入后，可与 B3a 并行）

- **目标**：精修 `src/gui/history_shell.rs` 中的右侧控制抽屉（或拆出 `src/gui/history_drawer.rs`）。
- **允许修改的文件**：
  - 新建 `src/gui/history_drawer.rs`（若拆出），并在 `src/gui/history_shell.rs` 接线。
- **禁止触碰**：`app.rs`、`official_history.rs`、`data.rs`、`coach_export.rs`。
- **约束与验收**：
  1. 只读消费 `&[HistoryRunRow]` 与 `&DualPbSummary`，点击行只发送 `HistoryShellAction::SelectRun(RunId)`。
  2. 严格保留顶部 3 列 KPI（`全历史 PB` + `完整 PB`、`平均分数`、`平均命中率`）、`全部最近（时间流）` ↔ `仅看本项目`、`全部来源` / `● 仅完整` / `○ 仅官方`、搜索框与当前选中局就地展开手风琴详情。
  3. 窄窗折叠态下可正常展开/收起，不挤占回放视口。

---

## 包 B4：官方局详情与诚实降级卡精修（需等待 A3 合入后）

- **目标**：精修 `src/gui/history_shell.rs` 中的 `render_in_run_perf_curve`、`render_official_summary_header` 与 `render_official_degradation_card`（或拆出 `src/gui/official_detail.rs`）。
- **允许修改的文件**：
  - `src/gui/official_detail.rs` / `src/gui/history_shell.rs`
- **禁止触碰**：`src/gui/tabs/*`、`src/gui/replay_panel.rs`、`src/types.rs`、`app.rs`（不得自行构造 `AiCoachSessionReport`）。
- **约束与验收**：
  1. 仅消费 `RunCapabilities` 与 `PerfDecodedRun`。
  2. `.perf` 曲线支持按实际有效时长标轴、悬停显示每秒开火/命中/命中率/击杀/分数增量；`OfficialCsv` 与无事件 `.perf` 显示诚实提示。
  3. 置灰页签**严禁使用 `add_enabled(false)`**，必须保持可点击并打开降级说明卡，含 `返回局内曲线` 与 `跳到本项目最近完整局`（若存在）。

---

## 包 B5：概览页 & 设置页视觉整理（可并行）

- **目标**：
  1. 概览页（`src/gui/pages/overview.rs`）：按 v2 规格书优化视觉层次，并可选叠加只读官方活跃统计，**严禁破坏 5 段结构与 `bento_card` 双 `300px` 等高卡片**。
  2. 设置页（`src/gui/app.rs` 中 `render_settings_*` 或拆出 `src/gui/settings_view.rs`）：按 4 组居中卡片（最大宽 `760px`）重排现有设置控件。
- **禁止触碰**：概览日历本地自然日算法、`AppSettings` 既有字段语义、存储删除逻辑、系统级热键。
- **验收标准**：
  1. `test_overview_bento_cards_keep_fixed_heights` 必须 100% 原样通过。
  2. 设置页完整保留语言、字体缩放、配色预设、KovaaK's 目录、开机/跟随游戏启动、硬件与握法档案、保存目录迁移、AI Coach 初始化、检查更新及新 `include_official_history` 开关。
  3. 旧 `telemetry_settings.json`（含 `"ui_mode": "simple"` 与自定义 DPI/路径）反序列化测试全部通过。

---

## 包 B6：Rating / SensLab / AI Coach 视觉排布微调（串行接线）

- **目标**：
  1. `pages/rating.rs`：保留现有 6 维雷达、周期/项目筛选、5 条手部张力信号与跨页跳转，优化双栏卡片对齐与 `仅完整采集局参与评估` 标签。
  2. `sens_lab.rs`：利用 A3 预留的 `SensHeroViewModel` 优化结论前置 Hero 卡与参数对比区，**严禁改动拟合门槛、非凸保护与客观导出包**。
  3. `coach_export.rs`：视觉间距与预览栏微调，**严禁修改 `count_pending_unexported`、双通道、四格式、L3 单局确认、账本与删除链**。
- **验收标准**：
  - `test_objective_ai_packet_contains_zero_subjective_recommendations` 原样通过；
  - Rating 张力信号与 SensLab 三态（低置信 / 非凸 / 凸）及 Coach 账本单测全绿。

---

## 包 B7：生产入口无头回归测试补全（合入后最后执行）

- **目标**：基于真实生产入口（非 `screenshot_gallery` 拼装假壳）补全回归测试。
- **允许修改的文件**：`src/gui/history_shell.rs`、`src/gui/app.rs` 测试模块、`tests/`。
- **必须验证的组合工况**：
  1. 宽窗（`1360×840`）与窄窗（`900×760`）× `1.35x` 字体缩放 × 折叠/展开左侧导航 × 中英文。
  2. 真实点击路径：`Telemetry → OfficialPerf → OfficialCsv → Telemetry`，断言 `current_report` 与 `current_replay` 在切换官方局后立即清零。
  3. 官方局下置灰 Tab 可点击并弹出降级卡；回放页在窄窗大字体下视口高度/宽度可用且不重叠。
- **验收标准**：`cargo test` 全绿，`cargo build --release --bin kovaaks-telemetry` 与 `--bin dump-inspector` 零警告。
