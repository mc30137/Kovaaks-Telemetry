# QA 架构调研与轻量 MVP 规划（QA_PLAN.md）

> 调研日期：2026-12-09 · 角色：QA 架构调研员（只读）
> 基线：v1.3.8（`main` @ `dca16bd`，含未提交红队加固工作区）
> 本文所有数字均为本机实测；未修改任何业务代码、未安装任何依赖、未切换分支。

---

## 0. 核心结论

1. **门禁实测全绿**：`cargo test` exit 0（红队 11 / 配对 14 / 合成回放 6 尾部实测全过，与 NOW.md 316 基线一致）；`py -m py_compile` 双副本 exit 0。
2. **清单资产**：用户模板中「批量下载目录」占位符未填写，全盘搜索未发现该目录。本机实际仅 **3 份清单 JSON**（2 本地 + 1 官方在线进行中），**7 条目 / 7 去重项目名**；对照本机 **209 个去重 .sce 名** → **7/7 已就绪（100%），0 缺失**。
3. **离线压测语料远超预期**：1989 `.perf` + 1989 `Stats.csv` + 215 `.sce` + 137 遥测主报告 + 27 回放侧车，全部可只读自动化回归。
4. **Top5 盲区**（详见 §3）：① 全自动点射被误判连续光束（签名一/二无连续性守卫，代码确证）② 击杀/TTK 启发式漂移（负回血 / >16 靶 / 无敌未匹配）③ 换弹·多武器·快速重开计数器基线 ④ 退化数值与 GUI 静默跳局 ⑤ UI 极端数据与状态残留。
5. **MVP**：一键门禁 `scripts\qa_gate.ps1`（5 步）+ 5 个纯新增测试套件；零业务代码改动，待确认后实施。

---

## 1. 项目数据链路摸底

### 1.1 技术栈 / 构建 / 启动 / 测试框架

| 项 | 实测状态 |
| :--- | :--- |
| 语言/工具链 | Rust 1.100.0 `stable-x86_64-pc-windows-gnu`（无 MSVC，`cl.exe` 不存在）；Python 3.8+（`py` 启动器，AI Coach 脚本） |
| 关键依赖 | `eframe/egui 0.28`（glow）、`rustfft 6.2`、`serde/serde_json/bincode`、`windows-sys 0.52`；`Cargo.lock` 精确锁版本，**严禁 `cargo update`** |
| 构建 | `cargo build --release --bin kovaaks-telemetry` / `--bin dump-inspector`，零警告门禁；需注入 `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"` |
| 启动 | GUI 双击/Steam（单实例互斥锁 `Local\KovaaksRoute3TelemetryMutex`）；诊断 `dump-inspector.exe --once` / `--dump-sdk`；**Agent 禁止拉起 GUI**（沙盒桌面陷阱） |
| 测试框架 | Rust 内置 `#[test]`，无第三方测试框架、无 CI（`.github` 不存在）、无统一门禁脚本（仅 `scripts/package_release.ps1` 打包） |
| 测试构成 | 259 lib + 22 main + 4 `perf_reconcile` + 11 `redteam_attack` + 14 `stash_pairing` + 6 `synthetic_replay` = **316 passed / 0 failed / 1 ignored**（手工截图用例） |
| 本次实测 | `cargo test` exit 0；`py_compile` 模板+工作区双副本 exit 0（2026-12-09） |
| 工作区状态 | `main` 分支；6 个已跟踪文件修改（`perf_watcher.rs`/`ai_coach_schema.rs`/`data.rs`/`replay_recorder.rs`/`AGENTS.md`/`NOW.md`）+ 未跟踪 `tests/redteam_attack_test.rs`（红队加固**未提交**）；未跟踪 `Gemini-官方历史决策包/`（私有，不入库） |

### 1.2 外部输入清单（软件吃进的全部数据）

| # | 输入 | 本机实际路径 | 消费模块 | 失败模式 / 现有防御 |
| :--- | :--- | :--- | :--- | :--- |
| 1 | UE4 进程内存（实时） | `FPSAimTrainer-Win64-Shipping.exe`（UE4.26） | `process/attach+scanner+ue4_reflection` → `collector/memory_sampler` | 严格只读 `VM_READ`；AOB 扫描失败回退 `offsets_cache.json`；开局 50ms 快扫 ≤3s |
| 2 | RawInput 鼠标（实时 1000Hz） | 隐藏窗口 `WM_INPUT`（`RIDEV_INPUTSINK`） | `collector/raw_input` → `ring_buffer`（60,000 帧） | 增量并入 500Hz 帧；`raw_input_events` 累计计数 |
| 3 | `.perf` 官方成绩（protobuf） | `%STEAM_LIBRARY%\steamapps\common\FPSAimTrainer\FPSAimTrainer\performances\`（**1989 份**） | `collector/perf_watcher::parse_perf_proto` | `time_scale` 钳制 `0.25..=4.0`（未提交加固）；畸形 blob → `Err` 不 panic（红队 S3） |
| 4 | `Stats.csv` | 同上 `stats\`（**1989 份**） | `perf_watcher::parse_stats_csv` | 暂停扣除 / 击杀时间表 / 实测墙钟；CSV 早到宽限期 + 迟到 `.perf` 不二次导出 |
| 5 | `.sce` 场景文件 | `Saved\SaveGames\Scenarios\`（29）+ `steamapps\workshop\content\824270\`（186） | `collector/sce_map_loader`（回放几何）；`ai_coach_template/sce_parser.py`（物理目录） | 缺失 → 自适应靶室回退；`MAX_MAP_BOXES=1024`；坐标 ±20,000cm 过滤 |
| 6 | 灵敏度配置 | `Saved\SaveGames\PrimaryUserSettings.json` + `weaponsettings.ini` | `collector/sensitivity`（21 游戏比例换算） | 结算前重探测；局初/末偏差 >0.05 → `mid_run_changed` 剔除拟合 |
| 7 | `offsets_cache.json` | 项目根（494KB，380 类） | `process/ue4_reflection` | `--dump-sdk` 实机反射重生成 |
| 8 | `telemetry_settings.json` | 项目根 | `gui/settings` + `main.rs` | `AppSettings` 全字段 `serde(default)` |
| 9 | 遥测会话 JSON + 回放侧车 | `output/sessions/**`（**137 主报告 + 27 侧车**） | `gui/data.rs` 加载/聚合/旧存档自愈 | 脏 JSON → serde `Err` → **静默跳过**（`if let Ok(...)`，无警告徽章，见盲区 4） |
| 10 | AI Coach 账本 | `output/ai coach/state/coach_state.json` + `.state.json` | `gui/coach_export` + `ac_brief.py` | `exported` 以磁盘对账；`analyzed` 持久历史；水位线 `last_analyzed_ts` |
| 11 | 清单 JSON | 游戏 `Saved\SaveGames\Playlists\*.json` + `PlaylistInProgress.json` | `ac_brief.py --write-playlist`（**写**）；GUI 进度展示读 brief review 的 `playlist_name/playlist_file_path` | 软件**不直接解析游戏清单作为解算输入**；清单是 AI Coach 的输出物 + 进度展示依据 |
| 12 | AI Coach review JSON | `output/ai coach/reports/` | `gui/coach_export`（rx 结构，L122-124） | `playlist_name`/`progress` 字段驱动「今日练习」徽章 |
| 13 | RefleK's / ac_run 历史源 | `%USERPROFILE%\.refleks\runs\` 等 | `ac_brief.py sources.py` | 全源 1986 局口径（与 GUI 137 局口径**不可互相断言**） |

### 1.3 核心计算 / 分类 / 导出 / 界面模块地图

- **L1 挂载反射**：`attach.rs`（只读句柄）→ `scanner.rs`（.text AOB）→ `ue4_reflection.rs`（FNamePool/属性链）→ `dump_inspector.rs`（实机诊断）。
- **L2 采集**：`memory_sampler.rs`（500Hz、碰撞体三态 Sphere/Capsule/Box、武器计数器容错、复活探测）；`perf_watcher.rs`（.perf/CSV 解析配对、变速时长还原）；`raw_input.rs` / `ring_buffer.rs`；`sensitivity.rs`；`sce_map_loader.rs`。
- **L3 解算**：`math/projection_3d.rs`（视对齐靶面 UV、`compute_shape_normalized_radius` Box Chebyshev）；`kinematics.rs`（SG 求导/LDLJ/8–25Hz FFT）；`submovement.rs`（Meyer 拆解）；`analytics/` 六分析器（tracking/heatmap/reaction/flick/switching/smoothness）。
- **L4 导出**：`exporter/ai_coach_schema.rs::analyze_session`（总入口 L618）——光束三签名分类（L163）、官方击杀权威（L629）、盲窗补偿、TTK 口径（L943）、`sanitize_report_non_finite`（L1009）；`replay_recorder.rs`（125Hz 侧车、`UidAllocator` u16 上限）；`main.rs`（帧窗配对 `select_round_index_for_perf`、裁剪 `trim_frames_to_actual_round`、落盘）。
- **L5 GUI**：6 一级页 + History 7 Tab；`data.rs`（加载/自愈/光束两层判定/准心移速三层解析）；`coach_export.rs`（账本/导出）；`sens_lab.rs`（分桶拟合、双层客观隔离）；`replay_panel.rs`（2D/3D 双模）。
- **分类关键点**：`KpiMetricMode`（Click/BeamTracking/BeamSwitching）分流 KPI 第 4–6 卡；导出层 `is_beam_tracking_session` + GUI 旧 JSON 回退签名；`sce_parser.py` 物理六原型（static_micro/static_wide/dynamic_clicking/target_switching/reactive_tracking/smooth_tracking + unknown）。

---

## 2. 本地游玩清单资产盘点

### 2.1 目录定位结果（重要差异说明）

用户消息中「批量下载目录」与「KovaaK's 目录」两个占位符**均未填写**。已实际搜索：
`%USERPROFILE%\Downloads`、`%DOWNLOADS%`（含 BaiduNetdiskDownload）、桌面/文档、项目全目录、游戏目录按内容特征（`playlistName`/`scenarioList`）扫描。

**全机仅命中 3 份清单 JSON**（均在游戏目录内）：

| 文件 | 大小 | 性质 |
| :--- | :--- | :--- |
| `Saved\SaveGames\Playlists\AI_Coach_Daily.json` | 400 B | AI Coach 生成（`authorName: KovaaK's Telemetry AI Coach`） |
| `Saved\SaveGames\Playlists\test.json` | 337 B | 本地测试清单 |
| `Saved\SaveGames\PlaylistInProgress.json` | 738 B | **官方在线清单**「Apex - Crylix」（`playlistId 48623`，作者 DrUninstall，`shareCode KovaaKsPeakingFraggedFinisher`） |

KovaaK's 安装目录已自行定位：`%STEAM_LIBRARY%\steamapps\common\FPSAimTrainer`（注册表 `HKCU\Software\Valve\Steam` → `%STEAM_LIBRARY%`，仅一个库）。
**若另有「批量官网清单下载目录」，请补充路径；§2.3 统计管线可原样重跑。**

### 2.2 清单 JSON 实测字段结构（非猜测）

三份文件实读合并字段集：

```
playlistName      string   清单名
playlistId        int      官方在线 ID（本地清单为 0）
authorSteamId     string   作者 SteamID（本地为空）
authorName        string
description       string
hasOfflineScenarios bool
scenarioList      array    [{ "scenario_name": string, "play_Count": int }]
hasEdited         bool     ┐
shareCode         string   │ 仅 test.json / PlaylistInProgress.json 有；
version           int(31)  │ AI_Coach_Daily.json 缺这 5 个字段
updated           int(unix)│ （ac_brief.py 最小写入集）
isPrivate         bool     ┘
```

→ **消费端必须容忍字段缺失**（`AI_Coach_Daily.json` 无 `version/shareCode` 等）；`scenario_name` 与 `.sce` 文件名按项目 `normalize_name`（仅 ASCII 字母数字转小写）对齐。

### 2.3 就绪统计（项目同款归一化规则实测）

- 清单：**3 份 / 7 条目 / 7 去重项目名**。
- 本机 `.sce` 池：**215 文件 → 209 去重名**（6 组重名：1wall 6targets small、1wall6targets TE、Click and Move CS2、Narrow Strafe、POPCORN、Skeet Tracking，本地与创意工坊各一份）。
- 对照结果：**已就绪 7/7 = 100%，缺失待拉取 0/7 = 0%**。

| 项目名 | 就绪 | 来源 |
| :--- | :--- | :--- |
| Air CELESTIAL No UFO Medium | ✅ | workshop `3712861535` |
| Ascended Tracking 90 Small | ✅ | workshop `1563028985` |
| Ascended Tracking 90 invincible fixed | ✅ | workshop `2547237042` |
| Close LS Easy Dodge | ✅ | workshop `1845089024` |
| Smoothbot Click CRIT | ✅ | workshop `2310640227` |
| Click and Move CS2 | ✅ | 本地 `Saved\SaveGames\Scenarios` |
| Narrow Strafe | ✅ | 本地 `Saved\SaveGames\Scenarios`（workshop 亦有） |

**「就绪」口径说明**：上表为**软件回放几何视角**（`sce_map_loader::find_sce_file` 三根搜索可命中）。游戏可玩视角另有 `cache\SteamScenarioCache_Public.bin`（35MB 在线缓存）兜底——缺 `.sce` ≠ 不可玩，仅回放背景降级为自适应靶室（`estimate_room_bounds`）。

### 2.4 历史对局与官方语料资产

- 遥测：**137 主报告 + 27 回放侧车**（侧车自 2026-11-29 `efa7deb` 起导出期生成，旧局**不可补造**）。
- 场景分布 Top：1wall_6targets_small ×51、Tile_Frenzy ×15、SmoothBot_Perfected_Easier ×14、Whisphere_Viscose_Easier ×11、VT_Controlsphere ×8、StaticSwitchingVox ×5、Tile_Frenzy_Mini ×4、eth_Pasu_Micro ×4、VT_Pasu_Novice_S5 ×3、Pasu_Voltaic_Reload ×3、Smoothbot_Voltaic_Easy ×3、SmoothBot_Invincible_Goated_75 ×2、PGTI_Voltaic_Easy_80 ×1、Air_CELESTIAL_No_UFO_Medium ×1 等。
- 官方语料：**1989 `.perf` + 1989 `Stats.csv`**（与 `ac_brief --status` 全源 1986 局口径吻合）。
- 机制覆盖：光束（SmoothBot/Whisphere/VT）、点击（1wall/Tile）、转火（StaticSwitchingVox/Pasu）、慢放（SmoothBot Invincible Goated 75%、PGTI Voltaic Easy 80%）均有实机样本；**无敌纯跟枪（Ascended Tracking 90 invincible fixed）.sce 就绪但无历史对局**——正是盲区 2 的实测缺口。

---

## 3. Top 5 高危测试盲区（按风险×概率排序）

### 盲区 1（P0）全自动点射被误判连续光束 —— 签名一/二无连续性守卫【代码确证】

- **证据**：`ai_coach_schema.rs` L210-213 签名一（中位间隔 ≤25ms）**立即返回 true**，无任何覆盖率/断档校验；L216-228 签名二（批量写入）同样无连续性守卫。仅签名三（L236-269）叠加了覆盖率 ≥50% + 断档 ≤35% 守卫。
- **缺口**：红队 S2 两条攻击用例只打签名三（66ms  burst）。**≥40 发/秒（≤25ms）的全自动武器（LG 类）短点射 + 秒级停火**，间隔中位数仍 ≤25ms → 签名一直接判光束 → `shot_events` 清空、`flick_kinetics`/`reaction_time_funnel_ms`/`click_disturbance` 归零——逐发分析被**静默且不可恢复地销毁**。
- **实机复现**：`Smoothbot Click CRIT`（workshop 已就绪）；全自动快回血靶需短促爆发击杀的场景。
- **建议断言**：20ms 节拍 ×20 发 burst + 3s 停火 ×N → `is_beam_tracking_session == false` 且 `shot_events` 保留；互为约束：20ms 真连续光束必须仍判 true。

### 盲区 2（P0）击杀/TTK 启发式漂移 —— 负回血自动死亡 / >16 靶槽位搅动 / 无敌未匹配

- **证据**：`switching_analyzer.rs::detect_kills` L38-53：目标消失=击杀（`confirmed=!gap`）；血量归零=击杀（**不问是否由射击造成**）；>50cm 瞬移=未确认击杀。L59-73 TTK=击杀间隔/首枪参考。`ai_coach_schema.rs` L946-972：CSV 击杀数 ≠ 官方击杀数时回退启发式 confirmed TTK。
- **缺口 A（负回血）**：`health_regen<0` 场景靶标自动掉血至零 → 无射击也产生 confirmed 击杀，TTK 测的是**场景自动死亡节奏**而非玩家 TTK；CSV/官方计数不一致时口径混杂。
- **缺口 B（>16 靶）**：`MAX_TRACKED_BOTS=16` 截断；密集场景槽位 actor 更替 → `prev_bot` 找不到 → 走「消失=击杀」分支产生伪击杀。
- **缺口 C（无敌未匹配）**：现有 `test_zero_official_kills_suppresses_heuristic_false_kills` 只覆盖 **.perf 已匹配**分支；快速重开/watcher 漏配时回退启发式，无敌局可能被伪击杀污染。
- **实机复现**：`Ascended Tracking 90 invincible fixed`（就绪、零历史对局）；负回血转火场景（待 §4.2 A 套件对 209 个 .sce 做 `health_regen<0` 普查后锁定具体名单）。
- **建议断言**：负回血帧序列（health 线性归零、计数器零增量）+ 官方 kills=0 → `kills_total=0`/TTK=0；17+ 靶槽位搅动 → 零伪击杀；无敌未匹配 → 启发式击杀=0 或显式 `incomplete_frame_data`。

### 盲区 3（P1）换弹 / 多武器 / 快速重开的计数器基线

- **证据**：`compute_counter_spans` L104-110 按 `weapon_actor_id` 变化重置基线；`detect_beam` L181-183 把 `weapon_actor_id==0` 当通配（旧帧兼容）；`main.rs` `CounterDropGuard`（30ms 确认窗）+ `split_frames_at_reset`；stash 配对 ±5s 时间窗 + 开火亲和 + 上限 3。
- **现有覆盖**：`stash_pairing` 14 条 + `perf_reconcile` 4 条。
- **缺口**：a) **换弹是否重建武器实例**实机未知——若重建且计数器归零，可能被 `CounterDropGuard` 误判为新回合而切分帧窗；b) 多武器开局盲窗补偿取**首帧（武器 A）基线**，官方计数含武器 B → 归因漂移（有官方上限兜底不会超发，但 `integrity_check` 口径失真）；c) 5s 内 **3+ 次快速重开**，stash 上限 3 溢出淘汰最旧；d) 旧 JSON `weapon_actor_id=0` 通配可能跨武器拼接增量。
- **实机复现**：`1w2ts reload`、`Reflex Micro++ flick reload small`（workshop 就绪）；快速重开链。
- **建议断言**：局中武器 A(500)→B(0→300) → `fired_span=300` 而非 800；同 actor 换弹归零 → 不误切分或显式标记；3 连重开配对唯一正确。

### 盲区 4（P1）退化数值与 GUI 静默跳局

- **证据**：导出端 `sanitize_report_non_finite`（L1009）+ `is_finite` 守卫（L434/441）；analytics 仅 heatmap×2 / smoothness×2 / switching×1 处 `is_finite`，tracking/reaction/flick **0 处**（但有空切片守卫，`applicable = moving_duration_ms >= 300`）；`data.rs` L2766 `if let Ok(mut report) = serde_json::from_str(...)` → 损坏/NaN-null JSON **静默跳过，无警告徽章**。
- **缺口**：a) 零方差/单样本/全同帧 → LDLJ/FFT/P98 归一化分母 0 → 输出 0 或被 sanitize 成 0，UI 显示**误导性 0% 而非 N/A**；b) 旧 JSON 数值字段为 null（serde 对 NaN 的序列化产物）→ 整局反序列化失败 → 历史**无声丢局**；c) `time_scale` 边界 0.25/4.0（`Piano Tiles I 50% SLOW`、`Floating Heads Timing 400%` 均就绪）越界回退 1.0 后时长对账失真。
- **建议断言**：cam_rot/health/计数器注入 NaN/Inf → 报告全有限或显式 incomplete；零方差信号 → 各指标有限且 UI 语义为 N/A；null 字段 JSON → 加载不 panic 且跳过可计数（徽章/日志）。

### 盲区 5（P1）UI 极端数据渲染与状态残留

- **证据**：bento 定高守卫测试在；`screenshot_gallery` 4 个无头画廊；overview 冒烟 3 窗宽×中英×4 范围×3 指标；NOW.md 挂着 v1.3.4/5/6/8 四批**待人工验收**。
- **缺口**：a) KPI 横幅三模式（Click/BeamTracking/BeamSwitching）**跨会话切换残留**；b) 光束 vs 点击**混合对比** Δ（归零维度参与对比产生假差值）；c) 回放播放中切换会话 / 无侧车旧局；d) 大字体+小屏（<920px 折叠）与超宽 16:9 裁剪；e) 137→1986 全源历史侧栏性能；f) 存储清理后账本徽章（2026-12-08 已修，需回归守卫）。
- **自动化边界**：几何/不变量可无头断言；真实桌面视觉、字体渲染、DPI 缩放**不可纯自动化**（§4.3 替代手段）。
- **建议断言**：无头会话切换序列（点击→光束→转火→无侧车旧 JSON）→ shapes 几何不变量 + 零 panic；混合对比 Δ 仅对非归零维度计算。

---

## 4. 轻量落地规划（MVP）

### 4.1 本地一键门禁命令（设计，下一阶段实施）

```powershell
pwsh -NoProfile -File scripts\qa_gate.ps1 [-Fast]
```

| 步 | 内容 | 失败即停 |
| :--- | :--- | :--- |
| 1 | 注入 PATH + 断言 `rustc --version` 含 `gnu` | ✅ |
| 2 | 静态：`cargo build --release` 双 bin（`CARGO_TARGET_DIR=target\gate-release` 隔离，避免占用用户 GUI）零警告；`py -m py_compile` 双副本 `ac_brief.py` + SHA256 一致性 | ✅ |
| 3 | 现有测试：`cargo test`（316 基线） | ✅ |
| 4 | 新增回归（§4.4，纯新增测试文件） | ✅ |
| 5 | 汇总写 `qa/last_gate_report.json`（通过数/耗时/语料统计/跳过数） | — |

`-Fast`：跳过 release 构建，仅 cargo test + py_compile + 新增回归。预计耗时：全量冷构建 ~3–6 min，Fast 缓存态 ~1–2 min。
**红线**：不 `cargo update`；不拉 GUI；不写 `output/sessions`；不切分支/stash（防 1.6 autostash 卷走未跟踪数据）。

### 4.2 可全自动离线压测矩阵

| 套件 | 语料 | 方法 | 不变量 |
| :--- | :--- | :--- | :--- |
| **A .sce 批量解析** | 215 文件 / 209 名 | Rust `parse_sce_map_boxes` 全量 + Python `parse_sce_file`/`infer_physics_archetype` 全量（只读脚本 `qa/sce_census.py`） | 零 panic/异常；boxes≤1024；坐标有限；输出六原型普查 + `health_regen<0` / `hits_to_kill` 缺失 / `instances>16` 场景名单 → 喂 C |
| **B 官方语料回归** | 1989 .perf + 1989 Stats.csv | 只读批量 `parse_perf_proto` + `parse_stats_csv`（语料路径可注入，缺失时 skip 不 fail） | 零 panic；duration 有限>0；time_scale∈[0.25,4] 或回退；击杀/开火一致性；CSV 时间戳单调；暂停扣除非负 |
| **C 机制变异套件** | A 普查 + .sce 物理参数 | 按 `time_between_shots_s`/`health_regen`/`hits_to_kill`/`instances`/`max_speed`/`lr_change_s` 合成 `WorldFrameSnapshot` 序列：20ms burst+停火、负回血自动死亡、无敌 0 杀未匹配、17+ 靶槽位搅动、局中切武器、换弹归零、2s 极短局、>65s 空洞、NaN/Inf 注入、零方差 → `analyze_session` + `build_session_replay` | 盲区 1–4 全部断言；**互为约束对**（防误判 + 保真光束/真击杀） |
| **D 种子报告 GUI 加载** | 137 主报告 + 27 侧车 | 无头全量加载 + `aggregate_same_scenario_reports` + PB 定位 + 侧车时间轴 | 零 panic；跳过可计数；侧车帧时间轴 ±1ms 对齐；UID 稠密 |
| **E 无头渲染扩展** | D 种子 | `screenshot_gallery` + KPI 三模式切换序列 + 混合对比 | shapes 几何不变量；bento≤320px；无 NaN 文本 |

### 4.3 无法纯自动化的环节与最低成本替代

| 环节 | 原因 | 替代校验 |
| :--- | :--- | :--- |
| 实时内存挂载/反射 | 需游戏进程 | `dump-inspector --once`（1s 500Hz 基准，基线 Avg Tick Read 44.8–49.4μs / Jitter ≤0.08ms）；离线 `offsets_cache.json` schema 校验 + scanner PE 自检（已有） |
| RawInput 真实鼠标 | 硬件在环 | 每发布 1 次人工实机（任意点击局 + 任意光束局）；离线 raw_input 注入增量单测 |
| .perf/CSV 游戏侧生成 | 游戏行为 | B 套件已覆盖解析侧全量历史语料；生成侧仅实机 |
| 真实桌面视觉/字体/DPI | 沙盒 GUI 禁令 | 无头软件光栅器几何断言 + **人工清单 ≤10 项**（合并 NOW.md 四批待验收） |
| 游戏内清单完成流程 | 游戏 UI | 人工跑 `AI_Coach_Daily` 2 局验证徽章/进度；离线 coach_state 账本单测（已有） |

### 4.4 新增回归清单（纯新增，零业务代码改动）

| 文件 | 内容 | 优先级 |
| :--- | :--- | :--- |
| `scripts/qa_gate.ps1` | 一键门禁 | P0 |
| `tests/sce_bulk_parse_test.rs` + `qa/sce_census.py` | A 套件 | P0 |
| `tests/perf_corpus_regression_test.rs` | B 套件 | P0 |
| `tests/mechanism_mutation_test.rs` | C 套件（盲区 1 断言最先） | P0/P1 |
| `tests/gui_seed_load_test.rs` | D 套件无头 | P1 |
| `tests/headless_ui_sequence_test.rs` | E 套件 | P1 |

**约束**：新测试零新增依赖（沿用现有 serde/tempdir RAII 模式）；任何不变量失败 → **只记录并汇报**，业务代码修复另行提案审批（本阶段只读承诺）。

### 4.5 执行顺序与验收标准

- **Phase 0（本文档）**：用户确认方案 + 补充清单目录（若有）。
- **Phase 1**：`qa_gate.ps1` + A + B（纯只读语料，不依赖游戏运行）→ 门禁全绿 + 机制普查报告。
- **Phase 2**：C 机制变异（盲区 1 P0 先行）→ 不变量失败清单 + 最小修复提案（另行审批）。
- **Phase 3**：D + E + 人工清单 → 实机验收（用户执行）。
- **验收**：cargo test 316+新增全绿；release 双 bin 零警告；py_compile 0；1989+215 语料解析零 panic；盲区 1 互为约束对通过。

---

## 5. 风险与约束

1. **未提交红队加固在工作区**（6 文件修改 + 1 新测试）：门禁跑当前工作区；不切分支、不 stash（AGENTS.md 1.6 autostash 会卷走未跟踪数据）。
2. **无 CI**：门禁仅本地；GitHub Actions 需 GNU 交叉工具链，成本高，不入 MVP。
3. **Cargo.lock 锁版本**：新测试不得引入新依赖（`windows-link` 系新版会断链）。
4. **单实例互斥锁**：门禁用 `target\gate-release` 隔离目录，不触碰用户正在运行的 GUI。
5. **语料只读**：.perf/Stats.csv/.sce 只读不写；变异合成数据仅写 tempdir（RAII 清理，沿用红队模式）。
6. **清单目录占位符未填**：若用户补充真实批量目录，§2.3 统计需重跑（管线已就绪，归一化规则与项目一致）。
7. **口径隔离**：GUI 137 局与 ac_brief 全源 1986 局两套口径不可互相断言（AGENTS.md 2.9）；本报告分别标注。