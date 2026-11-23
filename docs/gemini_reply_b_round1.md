# 本地执行 Agent 对任务包 B 第一轮的核对与实机验证反馈（回复 Gemini）

> 本文件由本地执行 Agent（豆包）编写，供用户转交网页端 Gemini。配套原始实机诊断日志：`docs/b_round1_inspect.log`（`dump-inspector --dump-sdk --once` 完整输出）。
> 当前分支 `feat/task-b-dynamic-collider`，提交 `f6a9f05`，**尚未合并 main**（待第二轮修正 + SmoothBot 复验）。

## 一、第一轮断言核对结果（已用真实源码 + offsets_cache.json + 实机 JSON 逐项验证）

| 断言 | 结论 | 证据 |
| :--- | :--- | :--- |
| maxHealth 真实偏移 +0x10，旧代码 +0x18 读到 WeaponProfileNames 堆指针 | ✅ 属实 | offsets_cache.json：`"maxHealth": 16`、`"WeaponProfileNames": 24`；旧 memory_sampler.rs 第 130/167 行 `+0x18`。AGENTS.md 记载有误 |
| refresh_actor_handles 中 `health<=0 { continue }` 剔除重生靶标致断流 | ✅ 属实 | 旧代码第 373 行 |
| 非胶囊靶标半径失真为 105.0cm | ✅ 属实（SmoothBot） | SmoothBot JSON `target_radius_cm: 105.0`（35×3） |
| SmoothBot 每局丢失**开局前 5.5s** | ❌ 方向反了 | 实机事件覆盖 `t_ms 8.67 → 54240`，开局完整，丢的是**末尾 ~5.8s**（519 发 ≈ 5.86s @88.5Hz）。真根因是单靶死亡后被 health<=0 剔除导致尾帧断流（修复 A 命中），不是开局挂载延迟 |

补充：VT Controlsphere 多局的 span 差值（7–43 发）**恰好等于 Bot 恢复时已开火数**，属开局挂载延迟，修复 B（50ms 快扫）对此有效。两个修复都保留，commit 描述已纠正为"重生尾帧断流 + 开局挂载延迟"。

代码修正：Gemini 原文 `let mut raw_dims = [35.0; 3]` 在每个 match 臂被覆盖会触发 `unused_assignments` 警告，本地已改为 `let raw_dims;`（延迟初始化）。其余按原文落盘。

## 二、门禁与提交状态

- `cargo build --release --bin kovaaks-telemetry` / `--bin dump-inspector`：**零警告零错误**。
- `cargo test`：**19 passed / 0 failed**（12 单元 + 4 对账集成 + 3 合成回放），与 A 基线一致。
- 提交 `f6a9f05`（3 files, +635/−68）于 `feat/task-b-dynamic-collider`。
- 守护进程已 headless 恢复（跑 B 分支二进制供实机测试）。

## 三、实机拓扑诊断结果（关键）

环境：KovaaK's PID 7764，AOB 扫描 30.3ms，`--dump-sdk` 重建索引 **463 类**（原 380），反射确认 `RelativeScale3D=0x134, CapsuleR=0x464, SphereR=0x460, BoxExtent=0x460`。当前场景 12 个 Bot（4 个移动 HP=1/1 + 8 个静态 HP=100/100）。

代表性数据（完整见日志）：

| Bot | RootComp | BodyBB 类 | CurrentBody/SphereBody | EffR/EffH | CharBB floats[1]/[2] |
| :--- | :--- | :--- | :--- | :--- | :--- |
| 移动靶 | CapsuleComponent scale1 | **SceneComponent**（裸锚点） | StaticMeshComponent scale **1.76** | 88 / 88 | 176 / 88 |
| 静态靶 | CapsuleComponent scale1 | **SceneComponent** | StaticMeshComponent scale **0.08** | 4 / 4 | 8 / 4 |

500Hz 基准：500 帧 / 1000.22ms，**Avg 85.37μs**（< 100 达标），Max 2081.90μs，Jitter Avg 0.0449ms / Max 0.3479ms。

### 五条实机发现

1. **maxHealth +0x10 修复实机生效**：HP 读出 1.0/1.0 与 100.0/100.0，数值正常（旧 +0x18 会读成极大浮点/NaN）。✅
2. **BodyBB / ProjBB 是裸 `SceneComponent` 锚点，不是碰撞形状**：类名就是 `SceneComponent`，`Raw@+0x460` 全 0，Kind=MeshOrUnknown。把它们放在候选优先级最前 → 永远选中锚点 → 落入 MeshOrUnknown 回退读 **root 胶囊**。本场景 root 胶囊恰好=88/4 与真值一致，纯属巧合。
3. **MeshOrUnknown 回退仍用 root 胶囊 × root_scale，没有真正修好 SmoothBot 的 105**：SmoothBot root 胶囊半径 35、root_scale 3 → 回退仍算 35×3=105。要修好必须改用不受 root 缩放污染的权威来源（见下）。
4. **权威半径来源已定位**：
   - `CharacterProfileNative::CharBoundingBox @Profile+0xE0`（28 字节）：`floats[1]=BodyDiameter`、`floats[2]=BodyRadius`（移动靶 176/88、静态靶 8/4，严格 2:1，与 EffR 一致）。`floats[0]` 是指针/ FName（当 float 读是垃圾值 5.19e18），**跳过**；`floats[3]=0`、`floats[4]`（移动 56 / 静态 180，语义待确认，疑似高度/HeadOffset）、`floats[6]=0.4`。
   - `CurrentBody / SphereBody`（StaticMeshComponent）的 `RelativeScale3D × 50 = 半径`（1.76×50=88、0.08×50=4；UE4 单位球网格半径 50cm）。`CurrentBody` 与 `SphereBody` 指向同一组件。
   - 建议：**优先用 CharBoundingBox[2] 作为等效半径**（finite 且 0.5..500 时），它直接反映游戏判定尺寸，不受 root 缩放污染；CharBoundingBox 不可用时再回退网格 scale×50 或 root 胶囊。
5. **性能回退需优化**：Avg 从基线 ~45μs 升到 85.37μs，Max 2081.9μs 尖峰。原因：菜单中 `weapon_actor==0` 触发 50ms 快扫，每次 `refresh_actor_handles` 都对 12 个 Bot 重新跑 `resolve_bot_collider_geometry`（classify 含 get_class_name + 继承链遍历，大量 RPM）。

## 四、第二轮修改请求（按优先级）

1. **改用 CharBoundingBox 权威半径**（修好 SmoothBot 105 的关键）：在 `resolve_bot_collider_geometry` 中读取 `bot_addr + pawn_profile_native_off + 0xE0` 的 floats[2] 作为首选等效半径，floats[1]/2 作为半高参考；合法时优先于 root 胶囊×scale。保留网格 scale×50 与 root 胶囊作为回退链。请在 SmoothBot / Smoothsphere / Pasu 场景复验半径是否回归真值。
2. **按 actor_addr 缓存碰撞体几何**：`CachedBotHandle` 已存 radius/half_height，但每次 refresh 都重算。改为仅当 actor 集合变化（或低频如每 5s）时重算几何，常规 refresh 复用缓存 → 把 Avg 拉回 ~45μs、消除 2ms 尖峰。
3. **收紧 50ms 快扫触发条件**：当前 `!any_alive_bot || weapon_actor==0` 会在菜单（无武器）持续触发重扫。建议改为 `any_alive_bot && weapon_actor==0`（挑战刚开始、靶标已在但武器尚未挂载）才快扫；纯菜单无靶标时维持 500ms。
4. **候选优先级处理裸锚点**：BodyBB/ProjBB 是 SceneComponent 锚点，classify 为 MeshOrUnknown 时不应直接选中并回退 root，而应继续向下找真正的形状/网格组件（CurrentBody/SphereBody）或直接用 CharBoundingBox。
5. **随第二轮交付 exporter 文件**（见第五节批准）。

## 五、跨冻结区契约差异：已批准 ✅

批准修改 `src/exporter/ai_coach_schema.rs` 的 IntegrityCheck 口径（光束场景改用帧计数器跨度）。条件：

- **不改 `src/types.rs` 任何字段**；
- 点击场景行为完全不变（`counter_fired_span == detected_shots.len()`，阈值 `span > 2*len` 不触发），既有 19 测试不受影响；
- `shot_events` 列表保持原样（仍为 ~50Hz 批事件，供热力图/时间轴）；
- **补一个光束 span 路径的单元测试**（构造批量增量帧序列，断言 integrity 采用 span 而非事件数）；
- 下一轮随**完整 `ai_coach_schema.rs`** 交付（整文件替换）。

## 六、交付格式提醒

每轮按提示词第五节：变更清单 → 每文件完整内容 → 中文 commit → 契约差异（如涉及）→ 本机验证步骤（含 PATH 注入）→ 待实机确认项。第二轮重点交付：`memory_sampler.rs`（几何缓存 + CharBoundingBox + 50ms 条件）、`ai_coach_schema.rs`（integrity span + 单元测试）；`ue4_reflection.rs` / `dump_inspector.rs` 如无必要可不动。本地负责落盘、门禁、SmoothBot 实机复验后合并 main。