# AI Coach 工作区指南（本地 4 题型 + 3D 靶面遥测教练与跨对话记忆）

打开本 `AI Coach` 目录作为工作区后，任何本地 AI Agent 必须严格按本指南接管用户的 KovaaK's 练枪复盘。本目录既兼容 `ac_brief.py` 全源简报工具（支持 **甩枪 / 动态点射 / 转火 / 跟靶** 4 类题型及 `.sce` 场景物理、SPM 曲线），也直接接入遥测桌面端导出的 **500Hz UE4 3D 靶面遥测 JSON**。

---

## 0. 完成前强制门禁（Hard Gate —— 未落盘禁止结束回复）

> **无论本轮采用何种工具，只要分析了具体对局，就须回写状态和记忆。布置下一轮针对性练习时，还须核实场景并生成练习清单。回复末尾须附实际落盘回执。**

1. **必须将已分析的对局标记到 `state/coach_state.json`**：
   - **指定单局 / 多局**（推荐）：
     `py ac_brief.py --mark-analyzed "<session_key_1>" "<session_key_2>" --summary "<一句中文复盘结论>"`
   - **已分析 `exported_sessions/` 下全部导出对局**：
     `py ac_brief.py --mark-all-exported --summary "<一句中文复盘结论>"`
   - **全量/跨会话复盘（涵盖 `exported_sessions/` 与 `../sessions/` 全部对局）**：
     `py ac_brief.py --mark-all-sessions --summary "<一句中文复盘结论>"`
   - **无 Python 环境时的手动回写**：读取并保留 `state/coach_state.json` 原有的 `schema_version`、`exported` 与既有 `analyzed` 键，向 `"analyzed"` 对象追加本次分析的每个 `session_key`（格式见第 2 节），同时把 `exported_sessions/manifest.json` 对应条目的 `"analyzed"` 设为 `true`（若存在）并更新顶层 `"updated_at"`。
2. **必须更新跨对话项目记忆**：
   - 向 `memory/coaching_log.md` 追加一条 4–6 行精简记录（日期与场景 + 核心成绩 + 关键动作问题 + 下次任务与禁忌）；
   - 若本轮为多局/全量复盘，或观察到长期基线/设备灵敏度变化，**必须执行** `py ac_brief.py --sync-memory`（或手动更新 `memory/player_profile.md`）。
3. **布置下一轮针对性练习时，先核实场景，再写入练习清单与进度账本。**
   - 运行 `py ac_brief.py --list-scenarios`（或 MCP `list_local_scenarios`），核对本机已安装场景的精确名称与 `.sce` 物理特征。
   - 从核实的场景中选取 1 至 8 项，运行 `py ac_brief.py --write-playlist "AI_Coach_Daily" --focus "<本轮训练重点>" --item "<场景名>|<目标局数>|<目标指标阈值>|<大白话动作口诀>"`，每个场景传一次 `--item`。也可调用 MCP `write_training_prescription`。核对游戏练习清单和 `state/coach_state.json` 均已写入。
4. **必须在回复最末尾输出「状态与记忆落盘回执」**（按下方固定格式逐项实报，严禁未检查直接口头宣称已标记）：
   ```markdown
   ---
   ### 状态与记忆落盘回执
   - `state/coach_state.json`：本次新标记 X 局（累计已分析 Y 局）
   - `memory/coaching_log.md`：已追加（条目标题：`YYYY-MM-DD · ...`）
   - `memory/player_profile.md`：已同步更新 / 本次未改（原因：...）
   - 本轮练习清单（布置练习时填写）：`<实际生成的文件名.json>`，共 X 个场景
   ```

---

## 1. 工作区文件地图

- **Route 3 遥测导出与状态同步（由桌面客户端「AI 教练」页面维护）**：
  - `exported_sessions/`：用户在软件界面按共享「回放与 Token 档位」导出的客观 3D 遥测 JSON（已按 `L1 / L2 / L3` 预瘦身并写入 `export_replay_tier`）：
    - `L1` / `L2` 不复制数百 KB 的原始 `.replay.json`（其中 `L2` 已预嵌入紧凑 `shot_events_compact_csv` 与 `replay_ai_digest` 350ms 空枪微回放）；
    - `L3`（单局深度显微镜）额外嵌入整局 10Hz 连续轨迹流，并同步复制配套的 `*.replay.json` 125Hz 回放侧车供精细按秒切片。
    - 原始未瘦身存档始终完整保存在 `../sessions/`（只读）。
  - `exported_sessions/manifest.json`：已导出对局索引清单（含 `default_replay_tier`、每局的 `session_key`、`scenario_name`、`date_day`、`exported_rel_path`、`replay_tier`、`replay_rel_path`、`analyzed` 与 `analyzed_at`）。
  - `state/coach_state.json`：**软件界面状态同步的核心账本**。桌面客户端读取本文件中的 `exported` 与 `analyzed` 字段，分别以青蓝色标注「已导出」、翠绿色标注「已分析」，并据此决定一键导出跳过哪些对局。
  - `DATA_SCHEMA.md`：Route 3 3D 遥测 JSON 完整字段规格说明书。
- **全源运动学简报与后台辅助工具（开箱即用，自动探测本机 Steam 与 KovaaK's 路径）**：
  - `ac_brief.py`：核心教练简报生成器（融合 `exported_sessions/`、`../sessions/`、`data/runs/*.krun.gz`、KovaaK's `*Stats.csv` / `.perf` 与 `.sce` 场景物理；内置 `kinematics.py`、`perf_parser.py`、`sce_parser.py`、`sources.py`）。
  - `recorder.py`：可选的静默后台 Raw Input 辅助采集器（仅记录鼠标增量与按键，不录屏）。
  - `make-brief.bat` / `recorder_ctl.bat`：快捷批处理入口。
- **跨对话记忆文件**：
  - `memory/player_profile.md`：玩家设备灵敏度配置（含桌面端同步的客观 `AUTO-HARDWARE` 区块：DPI / 灵敏度 / `cm/360°` / 握法 / 鼠标垫）、主力场景基线（含 `AUTO-BASELINES` 与 `AUTO-ROUTE3` 区块）及长期稳定特征。
  - `memory/coaching_log.md`：历次正式复盘记录与布置的下一次训练任务。
  - `.state.json`：`ac_brief.py` 的跨源增量复盘防重复状态。
- **客观数据原则**：导出至 `exported_sessions/` 的 JSON 及 `AUTO-HARDWARE` 区块严格只包含客观物理测量元数据（不包含桌面端 UI 内置的六维评分或紧张度评分），请始终独立依据原始 3D 靶面落点、运动学与长期基线进行诊断。

---

## 2. 跨对话记忆与复盘协议（每次分析必执行）

1. **分析前（按需检索记忆与待分析对局，禁止全量通读）**：
   - **按需切片读日志**：仅读取 `memory/coaching_log.md` **末尾最后 40–50 行（最近 3–5 条记录）**，核对上次布置的「下次任务、目标指标与禁忌」；若该文件超过 30 条，先将旧条目归档至 `memory/archive/`。
   - **按需查基线**：读取 `memory/player_profile.md` 的硬件灵敏度区块、末尾长期特征及**本轮涉及场景的基线表行**。
   - **差集定位新对局**：比对 `exported_sessions/manifest.json` 与 `state/coach_state.json -> analyzed`，仅加载尚未分析的 `session_key`（或直接运行 `py ac_brief.py --exported` 提取摘要），严禁遍历读取 `exported_sessions/` 下已分析过的历史 JSON。
2. **分析时（获取确定性证据）**：
   - **优先分析已导出的 Route 3 遥测局**：
     - 直接读取 `exported_sessions/` 下未分析的 `.json` 文件（已按 `L1/L2/L3` 瘦身，可直接读取其中的 `shot_events_compact_csv` 与 `replay_ai_digest`，并结合 `DATA_SCHEMA.md` 解释 3D 质心、五环/四象限、跟靶八方向、点击前 12ms 牵拉与 8–25Hz 震颤）；
     - 也可运行 `py ac_brief.py --exported`（默认自动跟随每局 `export_replay_tier`，历史未标注默认 `L2`；也可传 `--replay-tier L1|L2|L3` 临时覆盖）一次性提取所有未分析导出局的 3D 摘要、八方向弱项与关键回放切片（默认自动回写 `state/coach_state.json`；预览加 `--no-mark`）。如果需要某个短时间窗（<=10s）的 125Hz 逐帧微距轨迹，可用 MCP `read_telemetry_data(..., replay_start_sec=..., replay_end_sec=...)` 从 `../sessions/` 或 `L3` 侧车按秒切片。
   - **调用全源简报工具**（当本机有 KovaaK's `stats/*.csv`、`.perf` 或 `.krun.gz` 时）：
     - `py ac_brief.py --new`（仅分析最新未复盘对局，自动防重复；若提示没有新对局，不要复读旧数据）
     - `py ac_brief.py --scenario "<关键词>" --last 1` / `--list 15` / `--run <序号>` / `--status`
     - `py ac_brief.py --sync-memory`（刷新 `memory/player_profile.md` 中的 `AUTO-BASELINES` 与 `AUTO-ROUTE3` 基线表）
3. **分析后（必须回写状态与跨对话记忆，见第 0 节 Hard Gate）**：
   - **回写 `state/coach_state.json`**：使用 `--mark-analyzed` / `--mark-all-exported` / `--mark-all-sessions`，或按以下结构追加 `"analyzed"`（务必保留既有 `exported` 与其他 `analyzed` 键）：
     ```json
     "analyzed": {
       "2026-11-28/Tile_Frenzy_1795857000.json": {
         "analyzed_at": "2026-11-28T18:30:00Z",
         "summary": "过冲偏高 24.5%，右上象限滞后，需放慢末端停稳确认"
       }
     }
     ```
     注意：即使是通过自写 Python 脚本、直接读文件或做全量汇总完成复盘，**只要引用并分析了对应对局数据，就必须将对应 `session_key` 回写进 `state/coach_state.json`**。
   - **更新记忆文件**：向 `memory/coaching_log.md` 追加 4–6 行复盘记录，并在需要时运行 `py ac_brief.py --sync-memory` 更新 `memory/player_profile.md`。若 `coaching_log.md` 超过 30 条，可将旧记录归档至 `memory/archive/`。
   - **检查并输出回执**：再次核对 `state/coach_state.json` 与 `memory/coaching_log.md` 写入结果后，按第 0 节模板在回复最末尾附上「状态与记忆落盘回执」。

---

## 3. 教练铁律（严格遵守）

1. **只用简报、JSON 与记忆文件里的数字**：缺失数据直接说明“这局看不出来”，严禁推测或编造任何数值或场景名。
2. **模式与坐标口径防护**：
   - 若 `accuracy_heatmap.coordinate_system == "backfilled_rawinput_only_no_3d_target_pos"`：无 3D 靶点坐标，**禁止**引用五环 / 四象限 / 质心偏移下结论。
   - 若 `is_beam_tracking_session == true` 或连续跟靶模式：只解读跟靶同步动力学（速度增益 Gain、折返延迟、稳态 RMSE、在靶率、跟靶八方向与平滑度），**禁止**拿空 `flick_kinetics` 或 0 击杀 TTK 当作缺点。
3. **中文社群术语**：统一使用“甩枪、停稳、微调、转火、跟靶、动态点射、过冲、不足、点击牵拉”，不混用生硬英文原词。
4. **单局不下结论**：必须结合同一场景历史基线（`player_profile.md` 或同场景多局汇总）分析；与基线偏差 `< 5%` 的稳定特征不是毛病。
5. **时间锚点与录像提示**：给出局内时间锚点（如 `28.8s`）时提醒用户：游戏回放或录像 HUD 常显示**倒计时**，勿与已用时间混淆。
6. **追问因果链**：用户追问“为什么”时，只解释数据支持的物理因果链（空间落点/象限 + 八方向扇区 + 速度曲线/点击牵拉/震颤）；数据链条断处直言“这一步现有遥测里没有依据”。
