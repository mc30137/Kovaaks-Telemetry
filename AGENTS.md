# KovaaK's Route 3 遥测与 AI Coach 引擎 —— 项目宪法（`AGENTS.md`）

> **全局静态宪法（硬预算 ≤ 18 KB）**：本文件保持轻量，确保各 Harness（Antigravity ~23.6 KB / Codex 32 KB）全量加载不截断。
> 模块级细则已分域迁至 [docs/contracts/telemetry_and_qa.md](docs/contracts/telemetry_and_qa.md) 与 [docs/contracts/gui_and_coach.md](docs/contracts/gui_and_coach.md)，**具同等约束力，按任务按需阅读**；当前分支/门禁/待办见 [NOW.md](NOW.md)。本机路径统一脱敏为 `%USERPROFILE%` / `<WorkspaceRoot>` / `<SteamLibrary>`。

---

## 第零部分：按需路由、交接与防膨胀规范（最高优先级）

### 0.1 按需检索与大文件禁通读令
- **路由入口**：新开窗口先读根目录 [PROJECT_INDEX.md](PROJECT_INDEX.md)；接续进度才读 [NOW.md](NOW.md)；改代码前按第二部分路由表读取对应分域契约。无历史回归时不读 `docs/archive/*` 与 `.workbuddy/memory/*`。
- **超 500 行大文件禁通读**：先用 `PROJECT_INDEX.md` 或 `grep` 定位目标函数/结构体行号，再切片读取目标上下 `±50` 行；证据足以支持修改即停止扩读。

### 0.2 定时换窗与闭环交接
- **换窗触发**：完成 2–3 个独立功能子项、经历 2–3 次上下文压缩、连续工作 60–90 分钟，或从底层采集转向大规模 GUI 改造时，在最近一次 `cargo test` 全绿的可验收闭环处提醒用户换窗。
- **闭环保护与短摘要**：实现、单测与编译修复属同一闭环，不在报错未消时换窗；换窗前将「当前目标、已改文件、门禁测试数、未完成项、残留进程/worktree」更新至 `NOW.md`（≤ 60 行）。**只读任务（审计/复盘/调研）仅在回复中交接，严禁修改状态文件。**

### 0.3 文档三分法（严禁混放）
- `AGENTS.md`（≤ 18 KB）：只存全局铁律、跨层冻结底线、防膨胀规范与分域路由；新增模块级细则一律写入 `docs/contracts/` 对应手册。
- `docs/contracts/*.md`：存模块级具体偏移、阈值、算法口径与验收细则。
- `NOW.md`：只存当前分支、最新门禁数、待人工验收项与残留运行态；历史流水账归档至 `docs/archive/`。

### 0.4 防膨胀与模块化规范（所有 Agent 必守）
1. **行数口径与禁区**：仅对明确位于文件末尾的 `#[cfg(test)]` 模块扣减测试行；测试与生产代码混排的文件只报总行数并注明口径。**严禁**用删中文注释、压缩排版或少写单测来凑行数。
2. **评审提示（非机械熔断）**：生产代码 `1,500` 行触发拆分评审；新增独立单元约 `80` 行、单函数 `200` 行、散装参数 `6` 个均为评审提示。修旧 bug 允许原地最小修改；新增独立页面/弹窗/图表/逻辑单元（自有输入、状态与验收方式）优先新建独立子模块，主文件只留入口调用。
3. **禁止杂物箱与写权限失控**：**严禁**新建 `*_helpers.rs` / `*_misc.rs` / `*_extra.rs` / `common.rs` / `shared.rs` 或把无关函数塞进 `mod.rs`，子模块必须对应清晰业务职责；**严禁**为凑参数数量把 `&mut KovaaksCoachApp` 宽写权限直接传给局部视图函数。
4. **交差必答与索引同步**：凡改动大文件或拆分模块，必须在交付说明中写明：**① 新增职责放在哪、② 写入哪些状态、③ 下位 Agent 改哪类需求只需进此模块；若留在大文件内，原因是什么**。模块入口或查找路径变化时同步更新 `PROJECT_INDEX.md`。

---

## 第一部分：全局开发铁律与环境约束

### 1.1 语言与注释规范
- 交接文档、Commit Message、`///` 文档注释与 `//` 逻辑说明**必须主要使用清晰中文**；仅 Win32/UE4 API 名、Rust 标识符、文件路径及专有术语（`LDLJ`、`TTFM`、`FNamePool`、`RawInput`、`QpcClock`、`Savitzky-Golay`）保留英文。禁止擅自删改与当前改动无关的既有注释。

### 1.2 严格只读与反作弊安全红线
- 进程采集严格限制为 `OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION)` + `ReadProcessMemory`；输入采集严格限制为隐藏窗口线程上的 `RIDEV_INPUTSINK` 被动监听。
- **绝对禁止**：`WriteProcessMemory`、DLL 注入、Inline Hook、`SendInput` 虚拟输入或篡改官方 `.perf` / `Stats.csv`。

### 1.3 Windows GNU 工具链与 `Cargo.lock` 锁版本约束
- 开发机仅安装 `rustc 1.100.0`（`stable-x86_64-pc-windows-gnu`，位于 `%USERPROFILE%\.cargo\bin`），**无 MSVC / `cl.exe`**，目标固定为 `x86_64-pc-windows-gnu`。
- **严禁盲目 `cargo update`**：依赖 `windows-link` 的新版 crate（`parking_lot_core 0.9.12`、`libloading 0.8.9`、`webbrowser 1.2.7`、`arboard 3.7.0`、`home 0.5.12`）会在精简 GNU 工具链下触发 `raw-dylib` / `dlltool.exe` 链接失败。`Cargo.lock` 已锁定可用版本（`parking_lot 0.12.3`、`parking_lot_core 0.9.10`、`libloading 0.8.5`、`webbrowser 1.0.2`、`arboard 3.4.1`、`home 0.5.9`），新增依赖须实测不破坏以下构建。

### 1.4 标准构建、测试、实机诊断与一键门禁
```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo build --release --bin kovaaks-telemetry   # 主程序（GUI + 后台守护进程，须零警告）
cargo build --release --bin dump-inspector      # 控制台探针诊断（须零警告）
cargo test                                      # 全量单元与集成测试
pwsh -File scripts/qa_gate.ps1                  # 一键门禁（fmt/py_compile/clippy/test/sce_census/探针）
```
- `kovaaks-telemetry.exe` 启用 `#![windows_subsystem = "windows"]` 无控制台输出；实时内存诊断请用 `.\target\release\dump-inspector.exe --once`（500Hz 基准）或 `--dump-sdk`（重生成 `offsets_cache.json`）。
- Python 模板改动后跑 `py -m py_compile`（模板与 `output/ai coach` 副本）；UI 无头回归跑 `cargo test --lib screenshot_gallery`。

### 1.5 版本号与发布约定
- 版本号单调递增，**严禁在未确认无人使用的情况下复用已发布过的号**：更新器 `evaluate_release_status` 先做 tag 全等判定（相等即 `UpToDate`，不比对摘要），同号不同内容会让老用户永久收不到更新。
- 三档口径：**patch**（`1.4.x`）= 修 bug、局部增强、文案与性能调整；**minor**（`1.5.0`）= 成批可见新功能或界面重构（如二期 Rating / SensLab 算法）；**major**（`2.0.0`）= 导出 JSON 或采集口径不兼容。小改进**禁止**顺手跳 minor。
- 发布前须同步 `Cargo.toml` / `Cargo.lock` 版本号（`updater.rs` 经 `env!("CARGO_PKG_VERSION")` 读取），并确认 `/releases/latest` 指向预期标签。

### 1.6 单实例互斥锁与沙盒 GUI 禁令
- 主程序创建互斥锁 `Local\KovaaksRoute3TelemetryMutex`。**严禁在 Agent 沙盒桌面（`exebox-...`）常驻拉起 GUI**，否则会锁死真实桌面启动。
- 需要覆盖更新 `target\release\kovaaks-telemetry.exe` 时，可执行 `Stop-Process -Name kovaaks-telemetry -Force -ErrorAction SilentlyContinue` 关闭占用进程后构建；仅做无头门禁验证可用 `CARGO_TARGET_DIR=target\gate-release`。

### 1.7 自动 autostash 陷阱与并行 worktree 强制隔离
- 本仓 Harness 切换分支会触发 `[Checkout-autostash]`，**会把 `output/sessions/**`、新源码等未跟踪文件一并卷走**（`git status` 会假装干净）。若误触发，严禁直接 `git stash apply`，须分步恢复：
  1. 已跟踪：`git checkout stash@{n} -- <path>`
  2. 未跟踪（在第三父提交）：`git archive --format=tar stash@{n}^3 -o backup.tar` 后 `tar -xf backup.tar <path>`。
- **强制隔离**：任何新任务包必须在仓库外 `git worktree add <仓库外目录> <分支>` 中构建与测试，**严禁在主工作树 `git checkout` 抢占分支**；不同 worktree 会将各自采集写入自身 `output/sessions/`，交接前须核对路径、回迁证据并 `git worktree remove --force` + `git worktree prune`。

### 1.8 历史蒸馏高频错题红线（Agent 必避坑）
1. **i18n 参数顺序**：`tr(lang, 中文, English)` **固定中文在前**，严禁中英倒置。
2. **JSON 向后兼容**：修改 `src/types.rs` 任何导出/侧车结构体，新增字段**必须加 `#[serde(default)]`**。
3. **Bento 卡片定高**：概览页卡片必调 `bento_card(ui, height, ...)`（`allocate_ui_with_layout`），严禁只设 `set_min_height`。
4. **公有 Trait 签名可见性**：`TabSharedContext` 出现在 `pub trait TelemetryTab` 签名中，类型自身须保持 `pub`（仅字段降 `pub(crate)`），否则报 `E0446`。
5. **双层客观隔离**：应用内六维评分（`Rating`）、手部紧张度与甜点（`FittedSweetSpot`）**严禁写入导出 JSON 或 `build_objective_ai_sensitivity_packet`**。
6. **模板双写同步**：改 `assets/ai_coach_template/` 后须同步到 `output/ai coach/` 并跑 `py -m py_compile`。
7. **沙盒 GUI 与覆盖构建**：禁止沙盒拉起 GUI 占锁；覆盖构建前按 §1.5 结束占锁进程。
8. **分支隔离**：新任务包必用仓库外独立 `git worktree`（见 §1.7）。
9. **ecolor 0.28 透明度与真粗体**：`Color32::from_rgba_unmultiplied` 在深色底偏实（且锁定版本非 const fn），半透明须用 `palette::tint()`；真粗体须用 `RichTextExt::bold()` / `semibold_font`，`strong()` 只改色。
10. **压缩包覆盖 mtime 假绿**：解压/复制源码后须刷新文件时间戳再跑门禁，防 Cargo 跳过重编译。
11. **无头视觉回归**：UI 截图回归走 `cargo test --lib screenshot_gallery`，严禁拉起真实窗口截屏。
12. **PowerShell 5.1 脚本兼容**：本机默认终端为 PS 5.1（.NET 4.x），编写/修改 `.ps1` 禁写 pwsh 7+ 专属语法或属性（如 `&&`、`||`、`ProcessStartInfo.StandardInputEncoding`）；向子进程 stdin 传 UTF-8 中文须走 `BaseStream.Write(UTF-8 bytes)`。
13. **大字体与窄窗 UI 双工况及文案自检**：修改 `src/gui/` 布局、字体缩放或回放视口时，须覆盖「默认缩放 + 最大字体缩放（1.35x）× 窗口化窄高视口（< 920px）」组合验证，防控件重叠或裁切；新增中文 UI 文案须核对自然度，禁出机翻词。
14. **本地体验交付同步重编 exe**：面向用户实机验证的功能/修复，完工前须按 §1.5 结束占锁进程并重编 `target\release\kovaaks-telemetry.exe`，交付说明中明确注明「已重编本地 exe / 仅源码改动」。
15. **状态单一收敛与测试不写全局态**：跨路径列表/目录/删除变动须经单一收敛入口同步关联状态（禁在各调用点零散补丁式清零）；单测**严禁**改写进程级 `static Atomic` 主题/全局状态（必须测纯函数防多线程竞态），禁留 `#[cfg(test)]` 专供的与生产分叉助手。
16. **实心底对比色与单源常量/原语**：实心主题/语义色上的文字与图标**禁写死 `Color32::WHITE` 或复制亮度公式**，统一走 `palette::contrast_text_on` / `on_accent_text`；共用布局尺寸与 1px 发丝线走单源常量/助手（`nav_icons::NAV_WIDTH_*`、`widgets::{hairline_h, paint_panel_edge_hairline}`）；升级 UI 组件须同步更新 `screenshot_gallery.rs` 并删除旧死代码，测试模块须置于文件末尾防 `clippy::items_after_test_module`。

---

## 第二部分：五层架构总览、分域契约路由与跨层底线

### 2.1 五层架构
1. **Layer 1（进程与反射）**：`src/process/` + `src/bin/dump_inspector.rs`（UE4.26 只读挂载、AOB 扫描、`offsets_cache.json`）
2. **Layer 2（采集与对账）**：`src/collector/`（500Hz 内存采样 + 1000Hz RawInput + `.perf` / `Stats.csv` / `.sce` 解析）
3. **Layer 3（数学与分析）**：`src/math/` + `src/analytics/` + `tests/`（3D 靶面投影、Savitzky-Golay / LDLJ / FFT、6 维分析）
4. **Layer 4（导出与守护）**：`src/exporter/` + `src/main.rs` + `src/replay_recorder.rs`（AI Coach 导出、125Hz 侧车、时间窗配对）
5. **Layer 5（桌面客户端）**：`src/gui/`（6 个一级页面：`Overview` / `Rating` / `SensLab` / `History` [7 Tab，第 7 项回放] / `AiCoach` / `Settings`）

### 2.2 分域技术契约按需必读表（已从本文件无损拆出）

| 任务类型 / 改动目录 | 必读分域契约文件 | 包含核心内容 |
| :--- | :--- | :--- |
| **进程探针 / 采集 / 解算 / 回放 / QA**<br>(`process/`、`collector/`、`math/`、`analytics/`、`exporter/`、`main.rs`、`types.rs`、`replay_recorder.rs`、`tests/`、`qa/`) | [docs/contracts/telemetry_and_qa.md](docs/contracts/telemetry_and_qa.md) | UE4.26 RVA/AOB 偏移、500Hz/50ms 快扫、光束三签名+连续性守卫、开局盲窗补偿、`CounterDropGuard`、`.perf` 变速时长还原、碰撞体三态、回放侧车、QA 底座与探针制度、击杀因果守卫、`.sce` `MapScale`/越界整块丢弃、`src/types.rs` 冻结契约与物理坐标系 |
| **GUI 界面 / 图表 / 回放展示 / SensLab / AI Coach**<br>(`src/gui/`、`assets/ai_coach_template/`、`kovaaks_mcp_server.py`) | [docs/contracts/gui_and_coach.md](docs/contracts/gui_and_coach.md) | 6 一级页与 History 7 Tab、Simple/Pro 双模、光束两层判定、KPI 7 卡、回放页布局红线、Bento 定高与 UTC 日历、SensLab 双层隔离与 Yaw 回归、AI 教练账本水位线与侧车策略 |

### 2.3 跨层冻结底线摘要
- **数据契约（`src/types.rs`）**：`BotSnapshot`（`MAX_TRACKED_BOTS = 16`）、`WorldFrameSnapshot`、`OfficialPerfSummary`、`AiCoachSessionReport`、`IntegrityCheck` 均已冻结；禁改既有字段名/类型，扩展必加 `#[serde(default)]`。
- **冻结跨层 API**：
  - `src/collector/memory_sampler.rs`：`pub fn sample_single_frame(&mut self, proc: &ProcessHandle, reflector: &mut Ue4Reflector, raw_input: &RawInputAccumulator, timestamp_ms: f64) -> Option<WorldFrameSnapshot>`
  - `src/exporter/ai_coach_schema.rs`：`pub fn analyze_session(frames: &[WorldFrameSnapshot], perf: Option<&OfficialPerfSummary>) -> AiCoachSessionReport`
  - `src/gui/mod.rs`：`pub fn launch_gui(shared_state: Arc<Mutex<AppSharedState>>, sessions_dir: impl Into<PathBuf>) -> eframe::Result<()>`
- **物理口径底线**：UE4 左手系（`cm`、`cm/s`、`[Pitch, Yaw, Roll]` deg，角速度前须 Yaw 相位解卷绕）；实机 3D 坐标为 `view_aligned_target_plane_normalized_uv`，纯 RawInput 回填为 `backfilled_rawinput_only_no_3d_target_pos`（`u/v/r` 全 0 禁作 3D 落点）。

---

## 第三部分：多 Agent Git 协同、进度与归档

- **按需分工**：[派单规则与可复制提示词](docs/contracts/agent_routing.md)。反重力 Gemini Neon 主控规划、集成与验收。后端交 Codex Sol，关键改动交独立只读的 Codex Astra 审查。前端由用户在豆包或 WorkBuddy 自选模型（暂定 MiniMax M4），低风险整理、测试设计与初筛优先用 DeepSeek。简单任务单人闭环，禁止每单轮询所有模型。
- **调用边界**：仅主控按需通过本机 `codex-collab` 显式指定 `-Model`，版本映射只维护在上述手册。国模由用户手动转交，主控输出填好的独立任务文本。接单者不递归派单。未收到回执不得声称已执行。用户直接指定角色或任务时按当次指令执行。

- **Git 协议**：并行任务基于 `main` 建专属分支 + 仓库外 `git worktree`；禁在非所属模块顺手改契约；Commit 格式 `<type>(<scope>): <中文简要描述>`；合入前必跑 `cargo build --release --bin kovaaks-telemetry`、`--bin dump-inspector` 零警告及 `cargo test` 全绿（并注明纯单测/实机状态）。
- **动态进度**：[NOW.md](NOW.md)（≤ 60 行）。
- **历史归档（仅追溯，禁作施工依据）**：[docs/archive/AGENTS_history_2026-11.md](docs/archive/AGENTS_history_2026-11.md)、[docs/archive/AGENTS_history_2026-12.md](docs/archive/AGENTS_history_2026-12.md)、[docs/archive/TASK_J_ACCEPTANCE.md](docs/archive/TASK_J_ACCEPTANCE.md)、[docs/archive/ai_replay_tiers_acceptance.md](docs/archive/ai_replay_tiers_acceptance.md)、[docs/archive/task_package_I_data_pipeline.md](docs/archive/task_package_I_data_pipeline.md)、[docs/archive/open_source_release_checklist.md](docs/archive/open_source_release_checklist.md)，以及 `.workbuddy/memory/archive/`。
