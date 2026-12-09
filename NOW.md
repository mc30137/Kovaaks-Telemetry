# 当前开发状态与换窗交接单

## 终审返工：清零 5 项阻塞缺陷（2026-12-10，分支 `qa/fix-confirmed-bugs`，基于 `371a246`）

- **背景**：`371a246`（QA-BUG-001~006 初版修复）被首席终审打回 `REQUEST_CHANGES`，本轮逐条清零 5 项阻塞缺陷，**不触碰**已通过认可的 QA-BUG-001 / 002 / 005 与基线红队逻辑。
- **阻塞项 1（伪闭环 → 真接入生产链路）**：`load_scenario_map()` 单次扫盘 + 统一缓存返回 `ScenarioMapLoad { boxes, status }`；`load_scenario_map_boxes()` / `probe_scenario_map_status()` 收敛为薄包装（不再重复扫盘）。`src/gui/app.rs` 两处回放加载入口统一走 `apply_scenario_map_to_sequence()`，状态落到 `ReplaySequence::map_status`（`set_map_load()` / `map_is_degraded()`），回放页 `scenario_map_degradation_hint()` 显式提示降级。端到端回归：`src/gui/app.rs::tests::test_apply_scenario_map_exposes_status_end_to_end`。原探针 `sce_all_map_data_files_must_yield_geometry` **原样恢复并挂 `#[ignore = "QA-BUG-007：..."]`**（不删除、不弱化）。
- **阻塞项 2（击杀因果守卫对齐）**：`collect_shot_evidence_times` 与 `ai_coach_schema` 口径对齐——仅在 `weapon_counter_valid == true` 且**同武器**时计算正增量，基线只跟随有效读数帧；证据按 `f64::total_cmp` 排序；窗口端点改 `(t_prev.min(t_curr) - 250, t_prev.max(t_curr))` 防乱序反转。新增 3 条单测（无效读数恢复 / 换武器跳升 / 时间戳乱序）。
- **阻塞项 3（brush 级整体丢弃）**：`parse_vec3()` 只校验语法与有限性；`finalize_brush()` 在任一缩放后顶点超出 `MAX_COORD_CM` 时**整块丢弃 brush**（禁止逐顶点截断拼 0 厚度薄片）。新增 3 条单测。
- **阻塞项 4（无游戏环境全绿）**：3 条依赖本机 Steam 语料的用例在语料 / 游戏目录缺失时打印提示并跳过；环境无关的强断言回归由临时目录单测 + `tests/fixtures/scenarios/` 保证。
- **阻塞项 5（文档与报告）**：`AGENTS.md` §2.3 修正为「三条光束签名统一叠加 `passes_beam_continuity_guard()`」，§2.11 同步新契约；`scripts/qa_gate.ps1` 报告 `repo` 改 `"."`、`log` 改相对路径、`py_compile` 如实记录 `missing`；`qa/sce_census.py` 报告行新增 `source`，仓库内路径相对化、仓库外只留文件名。入库报告 **0 处 `-QAFIX` 临时绝对路径**。
- **新增登记**：QA-BUG-007（新版 JSON `[Map Data]` 几何解析待引擎侧语义确认，`CONFIRMED`，显式诊断已闭环）。
- **门禁实测**：`pwsh -File scripts/qa_gate.ps1 -ReleaseBuild` → **总体结论 PASS**；`cargo test` **364 passed / 0 failed / 2 ignored（12 套件）**；clippy **108 = 基线 108**，QA 自有文件 **0 告警**；双 bin release **零警告**；`known_bug_probes.still_failing = [sce_all_map_data_files_must_yield_geometry]`（QA-BUG-007 登记在案，不判定失败）。
- **待办**：本分支尚未合回 `main`；合并前需人工实机复核回放页降级提示。

## QA-BUG-001 ~ 006 闭环修复（2026-12-10，分支 `qa/fix-confirmed-bugs`）

- **工作树**：独立 `git worktree` `D:\Agent Workspace\Kovaaks Telemetry-QAFIX`（分支 `qa/fix-confirmed-bugs`，基线 `55ccca4` = 主工作树未提交的 QA 底座 + 红队加固）；主工作树 `main` **未触碰**（按 AGENTS.md 1.6 禁止在主树 checkout）。
- **裁定**：QA-BUG-001 / 002 / 003 / 004 / 005 全部 `FIXED`（无一 `REJECTED`：5 条均稳定复现且根因落在业务代码）；修复过程中交叉验证新发现并修复 **QA-BUG-006**（`.sce` 顶点未乘 `MapScale`，回放靶室整体错位 N 倍）。
- **业务改动（3 个文件）**：
  - `src/collector/sce_map_loader.rs`：`find_workshop_root()` 按目录存在性回溯创意工坊根（001）；`read_sce_text()` lossy 解码（002）；`ScenarioMapStatus` 四态 + `probe_scenario_map_status()` 显式诊断（003）；`parse_map_scale()` 单位换算（006）。
  - `src/analytics/switching_analyzer.rs`：击杀因果守卫（判定帧前 250 ms 内须有开火 / 命中 / 伤害增量或左键按下）（004）。
  - `src/exporter/ai_coach_schema.rs`：`passes_beam_continuity_guard()` 三签名统一叠加覆盖率 ≥ 50% + 断档 ≤ 35%（005）。
- **回归固化**：`tests/sce_bulk_parse_test.rs`（4 条常驻守卫，5 条探针 `#[ignore]` 全部移除）、`tests/seed_mutation_stress_test.rs`（2 条探针转常驻）、新增单测 8 条（`sce_map_loader` 5 + `switching_analyzer` 3）。
- **门禁实测**：`pwsh -File scripts/qa_gate.ps1` → **总体结论 PASS**；`cargo test` **356 passed / 0 failed / 1 ignored（12 套件）**；clippy **108 = 基线 108**，QA 自有文件 **0 告警**；`rustfmt` / `py_compile` / `sce_census` / 已知缺陷探针全部 PASS，`known_bug_probes.still_failing` 为空。
- **未决（需人工 / 引擎侧确认）**：新版 JSON `[Map Data]`（112 个真实场景）**几何仍未实现**，仅由 `UnsupportedFormat` 显式诊断替代静默降级；`objects[].rotation` 三分量语义与各 `mesh` 基尺寸缺乏引擎侧规范，双格式同名地图 `boxer1spnobounds` 位置集合 0 匹配（不同修订版），无法反推。
- **待办**：本分支尚未合回 `main`（主工作树仍有未提交改动）；合并前需按 AGENTS.md 4.4 跑 `cargo build --release --bin kovaaks-telemetry` / `--bin dump-inspector` 双 bin 零警告门禁。

## v1.3.8 GitHub 发布基线（2026-12-09）

- 本轮为「慢放场景对账 + 光束判定」专项修复，仅改 2 个源码文件 + 2 条回归测试，零新增依赖、零 schema 变更：
  - `src/collector/perf_watcher.rs`：`.perf` 变速场景（75% SlowMo）时长还原——真实墙钟时长 = `f5.f1 / f5.f10`；`time_scale` 缺失、`NaN`/`0.0` 或超出 `0.05..=20.0` 时回退 `1.0`，避免完整 60 s 帧流被裁成 45 s 引发缺帧。
  - `src/exporter/ai_coach_schema.rs`：`detect_beam_tracking_session` 新增签名三（中位间隔 ≤ `75 ms` 且落在中位 `±10%` 窗口的间隔占比 ≥ 80%），识别 75% 慢放 LG（实机中位 `61.59 ms`、`IQR 4.6%`）；配合 100 ms 定频点击（10 cps）与 40–146 ms 抖动连点的拒绝用例。
- 发布沿用纯净树流程：远端 `origin/main` 与标签 `v1.3.8` 均指向本次纯净树提交 `dcf413c`（`feat(release): v1.3.8 变速场景时长还原与定频慢速光束判据`），父提交为 v1.3.7 发布提交 `fc62dfa`；纯净树 91 文件，本次仅 4 个变更文件（`Cargo.toml` / `Cargo.lock` / `perf_watcher.rs` / `ai_coach_schema.rs`）。本地 `main` 归档提交为 `30604d2`，历史保持独立，不直接推送。
- Release：<https://github.com/mc30137/Kovaaks-Telemetry/releases/tag/v1.3.8>；附件 `kovaaks-telemetry-windows-x64.zip`（14,732,361 bytes，SHA-256 `BAE11D7440A9FE8D3703BF2287B08E5AFF9E106C035B4D6E3D3C5128462E1040`）与 `kovaaks-telemetry.exe`（20,103,496 bytes，SHA-256 `5010180718E15E7F482C74041860E4A45D2FB490D7C36A52F39C4D04AEA182A8`），远端 size 与 digest 已核验一致。下次发布以 `dcf413c` 为父提交追加新的纯净树提交。
- 发布前将 `offsets_cache.json` 的纯键序抖动还原为 HEAD 内容（464 类属性集合语义完全一致），避免 1.4 万行噪声进入发布 diff。

## 当前验收门禁（2026-12-09 实测）

- `cargo test`：**316 passed; 0 failed; 1 ignored**（259 lib 单元 + 22 main + 4 `perf_reconcile` + 11 `redteam_attack` + 14 `stash_pairing` + 6 `synthetic_replay`；忽略项为手工截图生成用例）。
- `cargo build --release` 主程序与 `dump-inspector` 双 bin 零警告；`ac_brief.py` 未改动，沿用 v1.3.7 哈希一致状态。
- 发布打包走 `scripts/package_release.ps1`（`dist/` 已刷新）。

## 红队健壮性加固与精修（2026-12-09，未提交）

- 新增 `tests/redteam_attack_test.rs`（11 条不变量断言，RAII 清理临时目录）与 `replay_recorder::tests::test_uid_allocator_caps_at_u16_max_without_wrapping`。
- 保留 5 项防御改动并消除技术债：
  1. `gui/data.rs::parse_timestamp_utc_to_epoch_ms`：字节切片改 `str::get()`，防非 ASCII 脏 JSON 冷启动 panic；
  2. `ai_coach_schema.rs::detect_beam_tracking_session`：签名三叠加连续性守卫（覆盖率 ≥ 50%、断档上限放宽至 35% 兼顾阻断离散点射与容忍慢放换弹/短暂停火）；
  3. `perf_watcher.rs::parse_perf_proto`：`time_scale` 收窄至 `0.25..=4.0`（原 `0.05..=20.0`），防异常 `.perf` 将权威时长放大/压缩最多 20 倍；
  4. `replay_recorder.rs`：`dt_ms` >65535 ms 空洞插零阶保持桥接帧（沿用空洞前最后一帧相机朝向与存活状态），对齐 `cam_keys` / `events` 时间轴；
  5. `replay_recorder.rs::UidAllocator`：达 `u16::MAX` 上限返回 `None`，防止目录溢出回绕。
- 回归：`cargo test` 316 passed / 0 failed / 1 ignored；release 双 bin 零警告。

## QA 自动化测试底座（2026-12-09，未提交）

- 按 `qa/QA_PLAN.md` 落地 4 项基建，**未修改任何业务代码**：
  1. 协作文档 `qa/bug_queue.md`（7 字段登记规范 + 5 条 CONFIRMED 缺陷 + 探针约定）与 `qa/BUG_PATTERNS.md`（BUG-PATTERN-01..15）；
  2. `scripts/sync_playlist_scenarios.py`（清单 3 份 / 7 条目 / 7 去重项目，本机命中 7、缺失 0；归档 7 个真实 `.sce` 到 `tests/fixtures/scenarios/` 并写 `_manifest.json`；`--probe-workshop` 实测 `Air CELESTIAL No UFO Medium`→`3712861535`、`Smoothbot Click CRIT`→`2310640227`；本机无 steamcmd → 生成 `qa/steam_console_download_commands.txt`）；
  3. `tests/sce_bulk_parse_test.rs`（8 用例）+ `qa/sce_census.py`（扫描 222 文件 / 49 例截断变异，原型分布 `smooth_tracking=65, static_micro=48, dynamic_clicking=38, target_switching=30, reactive_tracking=22, static_wide=16, unknown=3`）；
  4. `tests/seed_mutation_stress_test.rs`（真实 `.sce` 规则种子 + 固定种子 LCG 变异，覆盖 a–e 高危工况；统一不变量：无 Panic、无 `NaN`/`Inf`/负时长、命中 ≤ 射击、比例在合法区间、0 击杀无伪 TTK、零开火零击杀、回放 `duration_ms == Σ dt_ms` + UID 稠密）。
- **一键门禁**：`pwsh -File scripts/qa_gate.ps1` → `总体结论：PASS`（`rustfmt`/`py_compile`/`clippy`/`cargo test`/`sce_census` 全绿；clippy 108 条为业务代码既有基线，QA 自有文件 0 告警）。
- 门禁实测：**333 passed / 0 failed / 6 ignored**（259 lib + 22 main + 4 `perf_reconcile` + 11 `redteam_attack` + 6 `sce_bulk_parse` + 11 `seed_mutation_stress` + 14 `stash_pairing` + 6 `synthetic_replay`；忽略项 = 1 条手工截图 + 5 条已知缺陷探针）。
- **待修复 Agent 处理（均 `CONFIRMED`，本阶段只登记）**：
  - QA-BUG-001（P1）创意工坊 `.sce` 生产查找路径推导错位 → 186 个场景回放几何静默降级；
  - QA-BUG-002（P2）非 UTF-8 `.sce` 静默丢几何；QA-BUG-003（P2）新版 JSON `[Map Data]` 未支持（112/215 空几何）；
  - QA-BUG-004（P1）未匹配官方成绩时 `>16` 靶槽位更替被 `detect_kills` 判为击杀 → 零开火局 304 伪击杀 + 伪 TTK `31.25 ms`；
  - QA-BUG-005（P1）`detect_beam_tracking_session` 签名一/二无连续性守卫 → 6 段×20 发 burst + 3 s 停火被误判光束，`shot_events` 被清空。
- 已验证**非缺陷**的预判（见 `qa/bug_queue.md` §2.1）：负回血自动死亡 + 未匹配成绩不产生伪击杀；0 开枪 / 全空枪 / 极短局 / 200 秒超长局 / 暂停 + 时间戳乱序 / 特殊字符项目名 / 截断 `.sce` 均无 panic 与非法指标。

## 红队定向对抗测试（2026-12-10，未提交）

- 新增 `tests/redteam_timescale_test.rs`（1 用例）+ `tests/redteam_mechanism_switch_test.rs`（8 用例），已登记进 `scripts/qa_gate.ps1` 的 rustfmt / clippy 零告警清单；**未修改任何业务源码**，`qa/bug_queue.md` 未改动。
- 5 个高危面全部抗住 → **0 Confirmed Bugs**：`time_scale` 收窄对真实 1989 份 `.perf` 零误伤（真实值域 `0.70–1.50`，测试解码器与生产 `parse_perf_protobuf` 逐份交叉校验一致）；签名三新增守卫不误伤真实慢放光束（`SmoothBot Invincible Goated 75%` 规律性 99.7% / 覆盖率 99.8% / 断档 0% → 仍判光束）且仍阻断高断档点射；多武器切换与同 actor 计数器回落跨度正确（各 40 发）；时间戳解析 22 个外部输入零 panic；真实历史 JSON 删 8 个后加字段仍可加载。
- 门禁：**342 passed / 0 failed / 6 ignored**（12 套件）；clippy 基线仍 108，QA 自有文件 0 告警。
- 4 条**不入队**的待人工确认疑点：① 签名三断档阈值边界精确落在 35.0%（停顿 ≤350ms 判光束并清空逐发数据；真实场景 `Skeet Tracking` tbs=50ms/htk=14、`Tile Frenzy 180 Strafing 200%` tbs=46ms/htk=9 的武器间隔落在该区间）；② 光束+点击武器混用局整局判光束（45 个真实多武器场景存在此类射速组合，但未验证可否局中切武器）；③ 1 局 v1.3.8 前导出的存档 `SmoothBot_Invincible_Goated_75_87280b4bcfaf44819f98_1796814703.json` 会被 GUI 按陈旧 `is_beam_tracking_session=false` 渲染成点击口径；④ `accuracy_pct=null` 的存档被静默跳过（仅外部篡改可触发）。

## 待办与残留现场状态

- 发布时用户 GUI 进程（PID 43248，启动于 19:20）仍在运行旧版，需自行重启才能使用 v1.3.8。
- 尚待真实桌面人工验收汇总：v1.3.4 遗留点击/光束显示、慢放跳点、真实握姿样本；v1.3.5 AI 教练双栏页/删除对局/字体缩放/计数器兜底；v1.3.6 大字体小屏紧凑顶栏与超宽 16:9 视口裁剪；v1.3.8 慢放 LG 会话是否正常按光束口径导出。
- 分支与未跟踪目录：本地保留功能分支 `codex/v1.3.4-analytics`（`5a3e997`）；工作区未跟踪目录 `Gemini-官方历史决策包/`（私有决策包，不入库）。
- 数据侧回滚备份：`output/ai coach/` 保留 2026-12-08 账本愈合备份（`*.bak-20261208`）；`#1986`（88ms 时间锚点差）与 `11-30` 两局 RefleK's 残余口径说明见 [`docs/archive/AGENTS_history_2026-12.md`](docs/archive/AGENTS_history_2026-12.md)。
- 历史阶段日志与旧发布基线已归档至 [`docs/archive/AGENTS_history_2026-12.md`](docs/archive/AGENTS_history_2026-12.md)，源码路由见 [`PROJECT_INDEX.md`](PROJECT_INDEX.md)。
