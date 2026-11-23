# 任务包 E · 实机对账清单（Pasu / Static Switching / CubeBody + 光束回归）

> 执行前提：任务书（一）（二）的补丁已应用且本地门禁（两个 release 构建零警告 + cargo test 全过）已通过。
> 当前未检测到游戏进程；本清单需要你在真实桌面启动 KovaaK's 并实际游玩，Agent 负责取证与对账记录。
> 注意：不要在隔离沙盒桌面拉起 GUI（互斥锁陷阱，见 AGENTS.md 1.5）；调试结束清理 `kovaaks-telemetry` 后台进程。

## 0. 准备

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo build --release --bin kovaaks-telemetry
cargo build --release --bin dump-inspector
```

- 启动 KovaaK's（Steam 正常启动即可；若走 AI Coach 的 recorder.py 启动项会自动拉起遥测）。
- 确认遥测守护进程在跑（真实桌面可见 GUI 窗口）；或手动双击 `target\release\kovaaks-telemetry.exe`。
- 记录基线：修复前 SmoothBot 开局 span 偏差约 10–520 发（AGENTS.md 2.4）。

## 1. 连续光束跟靶回归（SmoothBot 或 Smoothsphere，≥3 局）

每局：
1. 进入场景后**立刻**开火跟靶（故意在开局第一秒就按住左键，用于暴露开局缺口）。
2. 每局时长 ≥60s，正常打完。
3. 局间执行一次：
   ```powershell
   .\target\release\dump-inspector.exe --once
   ```
   记录：Bot 碰撞体拓扑（SphereBody/CylBody）、武器句柄、首读计数器值、500Hz 基准（Avg Tick Read / Jitter）。
4. 全部打完后核对：
   - `output\telemetry_reconcile.log`：本批会话的`对账偏差告警`条数与偏差量，对比基线 ~500 发应明显缩小；
   - `output\sessions\<今日>\*.json`：`is_beam_tracking_session`（新标志）为 true；`shot_events` 不再出现数千条伪甩枪；`reaction_time_funnel_ms` 全 0；`click_disturbance` 归零；`tracking_analysis` 指标有效；`integrity_check` 开火/命中与官方 `.perf` 一致或偏差显著缩小；
   - GUI Tab 3/4 对光束会话的展示无 Panic（任务包 F 未动工前维持现有绕开逻辑即可）。

## 2. Pasu（动态点射，≥3 局）

- 目的：验证**不误伤**——移动目标但离散点击的会话必须保持点击解算。
- 每局正常打完（点射节奏，勿长按）。
- 核对 JSON：新光束标志为 **false**；`shot_events` 为真实点击数（与官方 shots_fired 同量级）；反应漏斗、点击牵拉、甩枪统计正常非零；`tracking_analysis.applicable` 可能为 true 但不触发光束口径。
- `dump-inspector.exe --once` 记录一次即可。

## 3. Static Switching（转火，≥3 局）

- 目的：验证转火/击杀解算与对账；此场景此前无完整实机对账记录。
- 每局正常打完，尽量覆盖多目标快速切换。
- 核对：`target_switching` 有真实转火事件；kills 与官方一致；`telemetry_reconcile.log` 无新增异常告警；新光束标志为 false。

## 4. 盒体 CubeBody 场景（≥1 局，建议 3 局）

- 目的：补齐任务包 B 遗留的盒体实机样本（此前只验证过 SphereBody/CylBody）。
- 选择靶标为立方体的场景（如含 Cube/Box 靶的 clicking 场景；若不确定哪个场景是盒体，先用 `dump-inspector.exe --once` 看碰撞体拓扑打印确认 `CubeBody`）。
- 核对：
  - `dump-inspector.exe --once` 打印的几何形态为 CubeBody，尺寸取自 `CharBoundingBox`（半径/总高），柱体半高修正规则不误触发；
  - 导出 JSON 的 `accuracy_heatmap` 投影落点合理（命中 r_norm ≤1 附近）；
  - 对账无异常告警。

## 5. 结果记录模板（Agent 填写后随 commit 提交说明归档）

| 场景 | 局数 | 官方开火/命中/击杀 | 遥测 span | 偏差 | 光束标志 | 告警条数 | 结论 |
|---|---|---|---|---|---|---|---|
| SmoothBot（光束） | ≥3 | | | | true | | |
| Pasu（动态点射） | ≥3 | | | | false | | |
| Static Switching | ≥3 | | | | false | | |
| CubeBody 场景 | ≥1 | | | | false | | |

验收线（AGENTS.md 任务包 E）：连续跟靶/点射各 ≥3 局；`对账偏差告警`明显减少；两个 release 构建零警告；cargo test 全过含新增测试。
