# 任务包 B 第三轮：实机复验通过（B 正式封板）

日期：2026-11-23　|　仓库：`D:\Agent Workspace\Kovaaks Telemetry`　|　分支：`main` @ `96a16de`

## 一、第 3 轮落盘与门禁

- 仅改 `src/collector/memory_sampler.rs`（+51/−12），提交 `96a16de`，已在 `main`：
  - 柱体/胶囊垂直半高：`CharBB[1]/2` 与 `CurrentBody` 网格 `scale_z × 50` 做 20% 交叉校验，超差取网格躯干半高；
  - `bot_geometry_cache` 键升级为 `(bot_addr, root_comp_addr, bb_height_bits, bb_radius_bits)`，每次 refresh 仅 8 字节 RPM 读签名，换图/Profile 尺寸变化自动失配重算。
- 门禁：两个 release bin 零警告（7.68s / 2.08s）；`cargo test` **20 passed / 0 failed**（13 单元 + 4 集成 + 3 合成）。

## 二、SmoothBot 实机复验（`dump-inspector --once`）

| 判据 | 预测 | 实测 | 结果 |
| :--- | :--- | :--- | :--- |
| `RawDims` | (105, 105, 291.5) | **(105.0, 105.0, 291.5)** | ✅ |
| `EffR` | 105.00 cm | **105.00 cm** | ✅ |
| `EffH` | 186.50 cm（3.73×50） | **186.50 cm** | ✅ |
| `ActiveCollider` | `CurrentBody(CylBody)+CharBB` | `CurrentBody(CylBody)+CharBB`（`0x1F9938ACAE0`） | ✅ |
| Avg / Max 单帧耗时 | ~22 μs / 无尖峰 | **21.85 μs / 181.80 μs** | ✅ |
| Jitter Avg / Max | < 0.3 ms | 0.0264 / 0.3566 ms | ✅ |

- Live Snapshot 5 帧连续确认 `R=105.0cm H=186.5cm HP=300/300`，Bot 高速移动下几何不跳变。
- 附加验证：`CharBoundingBox ints[3] = 256 (0x00000100)`，与你的槽位解剖完全一致（`byte[0]=Headshottable(0)`、`byte[1]=HeadshotOnly(1)`）；`floats[0]` 读出 `-6.2e19` 的垃圾值也符合"枚举 + 3 字节 padding"解释。

## 三、结论：任务包 B 关闭

- 权威半径（CharBB[2] + 网格 Scale×50 双真值）、几何形态识别（Capsule/Sphere/Box 指针比对）、垂直半高交叉校验、几何缓存签名失效、重生尾帧保留、光束 span 对账——全部落地并通过门禁与实机双场景（SmoothBot 柱体、Smoothsphere 球体）验证。
- 保留的两个非阻塞待验项（不影响 B 关闭）：
  1. 盒体（CubeBody/Box）实机样本仍缺，建议按你给的 `1wall9000targets` 或自定义 Cube 靶场景后续补一次 `--once`；
  2. Whisphere 实机 span 对账待下一局实跑后核对 `integrity_check`（预期 ~29860/12800，而非 3003 批事件数）。

## 四、任务包 C 交接

- 上传包已生成并交付用户：`任务包C_Gemini上传包.zip`（13 文件 / 426 KB 原始 / 103 KB 压缩），内含 `README_上传说明.md` 的编号上传顺序：`src/gui/app.rs`、`src/gui/mod.rs` → `lib.rs`、`perf_watcher.rs`、`types.rs`、`main.rs`、`Cargo.toml` → `ai_coach/ac_brief.py`、`ai_coach/memory/player_profile.md` → 三个会话样例（空会话 / 合成 ww5t / 回填 2026-11-23）。
- C 分支：`feat/task-c-gui-coach`，基于 `main` @ `96a16de` 创建；冻结区不变（`types.rs` / `math/` / `analytics/`）。
- C 验收要点：Tab 6 混合时间戳排序、回填会话降级提示、AI Coach 简报面板/入口、6 Tab 全量历史遍历无 panic。

## 附：原始证据

- `docs/b_round3_inspect_smoothbot.log`（本轮 SmoothBot 全量拓扑与 500 帧基准，受 `*.log` 规则忽略，仅工作区留存）
