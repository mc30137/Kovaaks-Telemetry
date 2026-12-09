# AI Coach 三档高密度回放导出 · 本地验收回执（2026-12-01）

> 依据：《AI Coach 三档高密度回放导出与 Token 优化 · 变更清单与本地 Agent 后续执行规划》Step 1–3。
> 执行分支：`feat/ai-replay-tiers`（基于本地 `main` `2bf730c`）。
> 验收在隔离目录 `target/e2e_tier_acceptance/`（已被 `.gitignore` 的 `/target/` 覆盖）完成，**未改动 `output/ai coach` 运行时账本**。

## 1. 同步与门禁

| 项目 | 结果 |
| :--- | :--- |
| 源码包 6 个文件同步 | `src/gui/coach_export.rs`、`kovaaks_mcp_server.py`、`assets/ai_coach_template/{ac_brief.py, DATA_SCHEMA.md, AGENTS.md, CLAUDE.md}` |
| 双写同步（Redline #8） | 上述 4 个模板文件已逐字节复制到 `output/ai coach/`（SHA-256 一致） |
| `py -m py_compile` | 退出码 `0`（Python **3.8.2**，同时校验仓库模板与 `output/ai coach` 副本） |
| `cargo test`（`CARGO_TARGET_DIR=target\gate-release`） | **205 passed; 0 failed**（170 lib + 11 main + 4 perf_reconcile + 14 stash_pairing + 6 synthetic_replay） |
| `cargo build --release --bin kovaaks-telemetry` / `--bin dump-inspector` | 均为 **0 warning**、退出码 `0` |

### 源码包中修复的两处阻断问题

1. **`E0762` 未闭合字符字面量**：`coach_export.rs` 的 `resolve_companion_replay_path` 原为 `!trimmed.contains('\')`（单反斜杠未转义，整包无法编译），已改为 `!trimmed.contains('\\')`。
2. **dead_code 警告（违反零警告门禁）**：`AiReplayDetailTier::BATCH_TIERS` 未被引用、`export_sessions_for_web_ai` 因 UI 改走 `_with_tier` 而失效。已让顶栏「批量回放档位」胶囊直接由 `BATCH_TIERS` 驱动（去掉手写索引映射），并为默认二档便捷入口补 `#[allow(dead_code)]`（测试仍在用）。

## 2. 五条验收清单回执

### ① 本地 Agent 侧车自动同步 + 状态去重

真实样本 `VT_Pasu_Novice_S5_1796017833`（主报告 55,182 B / 侧车 **582,313 B**、6,757 帧）：

- `export_sessions_to_ai_coach` 后 `exported_sessions/2026-11-30/` 同时存在 `.json` 与 `.replay.json`（侧车字节数 582,313 完全一致）。
- `manifest.json` 含 `"replay_rel_path": "exported_sessions/2026-11-30/VT_Pasu_Novice_S5_1796017833.replay.json"`。
- `load_coach_state` 回读 `exported = 1`，**`.replay.json` 未被计为独立对局**。
- 单测 `test_export_copies_companion_replay_sidecar_and_generates_three_tiers` 覆盖同一链路的合成场景，已随全量门禁通过。

### ② 一档 / 二档批量导出对比

同一样本分别导出 Markdown：

| 档位 | 文件名 | 体积 | 紧凑逐发表 | 2s 节奏轴 | 350ms 微回放 |
| :--- | :--- | ---: | :---: | :---: | :---: |
| L1 | `kovaaks_web_ai_L1_20261201_103225_1runs.md` | 1,938 B | ✗ | ✗ | ✗ |
| L2 | `kovaaks_web_ai_L2_20261201_103225_1runs.md` | 16,848 B | ✓（`id,t_s,hit,u_r,v_r,…,drift_r` 16 列） | ✓ | ✓（18/23 发空枪） |
| L3 | `kovaaks_web_ai_L3_20261201_103225_1runs.md` | 46,102 B | ✓ | ✓ | ✓ + 全程 10Hz 轨迹流 |

Token 预估（`estimate_session_tier_tokens`）：**L1 ≈ 1,050 / L2 ≈ 5,436 / L3 ≈ 12,936**，未优化原始 125Hz 直出 ≈ **212,498** →
L2 约省 **97.4%**、L3 约省 **93.9%**（与规划文档「73%~94%」一致且更省）。

### ③ 单局三档二次确认弹窗（egui 三明治层级）

新增无头回归 `tier3_confirm_backdrop_sits_above_main_overlay_and_only_closes_itself`：

- 屏幕中心最顶层 = `Order::Tooltip` / `ai_coach_tier3_confirm_window`；
- 确认框外空白 = `Order::Foreground` / `ai_coach_tier3_confirm_backdrop`；
- 点击确认框外遮罩后 `pending_tier3_confirm` 复位，且 `render_overlay` 返回 `CoachOverlayAction::None`（**不误关一级主面板**）。

弹窗正文包含「有效时长 / 125Hz 侧车帧数 / 登记目标数 / 离散开火数」与本局 L1–L3 + 原始 125Hz 的 Token 对比及题型适用范围。

### ④ `ac_brief.py --replay-tier L2`

在导出后的 AI Coach 工作区执行 `py ac_brief.py --exported --no-mark --replay-tier L2`：

- 输出命中 `## 4b. 3D 靶面空间遥测与生物力学诊断`；
- 含 `回放侧车：…（568.7 KB，125Hz 2D/3D 双模，已提取关键微回放）`；
- 含 `关键空枪前 350ms 靶面微距慢动作回放（抽样 10/23 发，-320ms -> … -> 0ms）` 与 10 条 `Miss#` 微距轨迹。

### ⑤ MCP Server 按秒切片

`read_telemetry_data(path, replay_tier='L2', replay_start_sec=2.0, replay_end_sec=4.0)`：

- `ai_digest` 键 = `['tier', 'pacing_2s_windows', 'miss_micro_replays_350ms', 'continuous_trajectory_csv']`；
- 2s 节奏窗 **31** 段、空枪微回放 **15** 条；
- 125Hz CSV **252 行**（表头 + 251 个 8 ms 采样点，精确覆盖 2.00–4.00 s）。

## 3. 遗留说明

- `ac_brief.py` 的 `--exported` 分支直接打印简报、不落 `--out` 文件（与既有实现一致，非本次改动引入）。
- 尚未做真实桌面 GUI 人工复核（项目铁律禁止 Agent 在隔离桌面拉起 `kovaaks-telemetry.exe`）；弹窗观感建议由用户在真实桌面点一次「三档完整回放」确认。
