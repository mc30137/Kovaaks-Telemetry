# 历史错题本（`qa/BUG_PATTERNS.md`）

> 用途：沉淀**逃过常规代码审查**的 Bug 模式（不是 bug 列表，bug 列表在 `qa/bug_queue.md`）。
> 每条模式回答四个问题：**症状** / **根因** / **为什么常规审查漏掉** / **防线**（可执行的自动化或流程约束）。
> 新增模式编号递增（`BUG-PATTERN-xx`），由撞出该类缺陷的 Agent 追加；每条防线必须落到具体门禁步骤或测试文件。

---

## 模式索引

| 编号 | 模式名 | 典型后果 | 现有防线 |
| :--- | :--- | :--- | :--- |
| BUG-PATTERN-01 | 外部字符串按字节下标切片 | 非 ASCII 输入 panic（冷启动即崩） | `tests/redteam_attack_test.rs::s1_*` |
| BUG-PATTERN-02 | 单一统计量 + 闭区间阈值判定 | 高频离散点射被误判为连续光束，逐发数据被静默销毁 | `tests/seed_mutation_stress_test.rs`（光束探针） |
| BUG-PATTERN-03 | 官方真值缺失时回退启发式 | 无敌 / 负回血局产生伪击杀与伪 TTK | `tests/seed_mutation_stress_test.rs`（a/d 工况） |
| BUG-PATTERN-04 | 计数器基线与回合边界混叠 | 换弹 / 多武器 / 快速重开导致 span 归因漂移 | `tests/stash_pairing_test.rs` + `tests/perf_reconcile_test.rs` |
| BUG-PATTERN-05 | 退化数值分母为 0 静默出 0 | 零方差 / 单样本显示误导性 `0%` 而非 `N/A` | `tests/seed_mutation_stress_test.rs`（b/c 工况 + 不变量） |
| BUG-PATTERN-06 | 解析失败静默跳过 | 脏 JSON 无声丢局，用户以为数据没了 | 压测机 JSON 往返断言（`serde_json::from_str` 必须成功） |
| BUG-PATTERN-07 | 增量字段窄类型饱和 | `dt_ms: u16` 空洞后时间轴永久错位 | `tests/redteam_attack_test.rs::s4_*` |
| BUG-PATTERN-08 | 定高布局只设 `min_height` | Bento 卡片被撑到 872px | `pages::overview::tests::test_overview_bento_cards_keep_fixed_heights` |
| BUG-PATTERN-09 | 颜色透明度走线性空间预乘 | 半透明底色在深色 UI 上偏实 | 视觉回归（人工）+ 配色对比度单测 |
| BUG-PATTERN-10 | 覆盖源码保留旧 mtime | Cargo 判定产物较新 → **测试假绿** | 门禁第 2 步强制 `touch` 刷新 + 隔离 `CARGO_TARGET_DIR` |
| BUG-PATTERN-11 | 序列化结构新增字段漏 `#[serde(default)]` | 读取历史存档直接崩 | 压测机「旧 JSON 缺字段」往返用例 |
| BUG-PATTERN-12 | 自动化 Agent 拉起真实 GUI | 沙盒桌面窗口不可见 + 占用单实例互斥锁 | 门禁红线：只跑无头测试，禁止拉起 `kovaaks-telemetry.exe` |
| BUG-PATTERN-13 | 对跨 JSON 往返的 `f64` 做位级相等断言 | **测试假红**（1 ULP 偏差被误报为业务缺陷） | `assert_json_roundtrip` 改用相对容差 |
| BUG-PATTERN-14 | 启发式回退缺少因果前置条件 | 零开火局产生 304 个伪击杀与伪 TTK（QA-BUG-004） | `assert_no_kills_without_fire`（已匹配 / 未匹配双路径） |
| BUG-PATTERN-15 | 不可逆降级判据缺少保守性守卫 | 高频 burst + 停顿被误判为光束，逐发数据被销毁（QA-BUG-005） | 探针 + 守卫互为约束用例对 |
| BUG-PATTERN-16 | 降级与成功共用同一返回值 + 外部文件「路径 / 编码 / 单位」假设未经真实数据校验 | `.sce` 几何在四种失败下都返回空 `Vec`，回放背景无声退化且整体错位（QA-BUG-001/002/003/006） | `ScenarioMapStatus` 四态诊断 + 真实语料 / 真实遥测交叉验证用例 |
| BUG-PATTERN-17 | 多入口局部维护选中态导致唯一标题与正文错配 | 切换保存目录或删光对局后，唯一项目标题滞留旧项目而详情/报表已切走或清空 | `app.rs::reconcile_history_selection` + `test_dir_switch_and_delete_all_reconcile_history_scenario_title` |
| BUG-PATTERN-18 | 实心主题色硬编码白字与单测改写全局原子配色引发竞态 | 活力橙/冰青底对比度不足，并行测试偶发互相覆盖全局主题色 | `theme.rs::palette::contrast_text_on` + `test_contrast_text_on_picks_higher_wcag_contrast_without_global_state` |
| BUG-PATTERN-19 | 无像素限宽手绘文本裁切与测试/生产分叉导致无头回归假绿 | 窄窗下长项目名裁掉右侧三角、设置卡文字穿过徽章、测试断言仍绿 | `test_long_scenario_trigger_clamps_to_narrow_width_and_popup_empty_states` + 逐枚图标边界断言 + `rect.intersect(clip)` |

---

## BUG-PATTERN-01 —— 外部字符串按字节下标切片

- **症状**：`timestamp_utc` 含多字节字符时进程 panic；单份脏 JSON 即可让 GUI 冷启动扫描历史目录时整体崩溃。
- **根因**：用 `&s[16..]` / `rest[1..3]` 等**字节下标**切 UTF-8 字符串，未先校验字符边界。
- **为什么常规审查漏掉**：审查者默认该字段「一定是自己写出去的 ISO-8601」，忽略了它是**磁盘可写、第三方可污染**的外部输入。
- **防线**：任何外部输入字符串的切片一律用 `str::get(..)` 或 `chars()`；红队 S1 对 13 种恶意时间戳做 `catch_unwind` 全量断言。

## BUG-PATTERN-02 —— 单一统计量 + 闭区间阈值判定

- **症状**：全自动武器的短点射（≥40 发/秒 + 秒级停火）被判定为连续光束，`shot_events` 被清空、甩枪 / 反应漏斗 / 点击牵拉全部归零，逐发分析**不可恢复地**被销毁。
- **根因**：判定只用「增量事件间隔中位数 ≤ 阈值」这一个统计量，签名一 / 二**没有任何连续性守卫**；阈值取闭区间（`≤ 25ms` / `≤ 45ms`）使边界工况恰好落入。
- **为什么常规审查漏掉**：单看阈值与实机标定数据（SmoothBot 12.1ms）完全自洽，只有构造「高频 + 断档」的**对抗样本**才暴露；常规用例只覆盖「真光束」与「慢速点击」两端。
- **防线**：判定类逻辑必须配**互为约束对**的用例（真光束必须仍判 true / 离散 burst 必须判 false）；压测机内置 20ms burst + 3s 停火探针。

## BUG-PATTERN-03 —— 官方真值缺失时回退启发式

- **症状**：无敌纯跟枪局、负回血自动死亡局出现**伪击杀**与**伪 TTK**（测的是场景自动死亡节奏而非玩家水平）。
- **根因**：`detect_kills` 以「目标消失 / 血量归零」为击杀判据且**不问是否由射击造成**；官方 `.perf` 未匹配时 `kills_total` 回退启发式。
- **为什么常规审查漏掉**：现有回归只覆盖「`.perf` 已匹配」分支；快速重开 / watcher 漏配导致的未匹配路径没有用例。
- **防线**：压测机对「已匹配 kills=0」与「未匹配」两条路径分别断言 `kills_total == 0` 且三项 TTK 归零。

## BUG-PATTERN-04 —— 计数器基线与回合边界混叠

- **症状**：换弹 / 多武器 / 5 秒内多次快速重开后，`integrity_check` 口径失真或帧窗被误切分。
- **根因**：按 `weapon_actor_id` 变化重置基线；`weapon_actor_id == 0` 被当作通配（旧帧兼容）；stash 配对有上限 3。
- **为什么常规审查漏掉**：单局单武器的正常路径永远正确，只有**跨回合残留帧**混入才暴露。
- **防线**：`stash_pairing` / `perf_reconcile` 套件 + 压测机「局中切武器 / 计数器回落」工况。

## BUG-PATTERN-05 —— 退化数值分母为 0 静默出 0

- **症状**：零方差 / 单样本 / 全同帧时 LDLJ、FFT、P98 归一化分母为 0，输出被 sanitize 成 `0`，UI 显示误导性 `0%` 而非 `N/A`。
- **根因**：只在部分分析器加了 `is_finite` 守卫，且「无数据」与「数据为 0」在类型上不可区分。
- **为什么常规审查漏掉**：`0` 是合法值，数值断言（有限、非负）全部通过，只有语义断言（应当是 N/A）才会失败。
- **防线**：压测机统一断言「全链路无 NaN/Inf」+「0 击杀局不出现伪 TTK」；语义 N/A 缺口另记 `qa/bug_queue.md`。

## BUG-PATTERN-06 —— 解析失败静默跳过

- **症状**：损坏或含 `null` 数值字段的会话 JSON 被 `if let Ok(..)` 静默跳过，历史对局**无声消失**。
- **根因**：加载路径没有「跳过计数 / 警告徽章」，错误被吞在聚合层。
- **为什么常规审查漏掉**：静默跳过在功能上「不崩」，只有统计对账（局数少了）才可见。
- **防线**：压测机对每份合成报告做 `serde_json` 序列化 → 反序列化往返，反序列化失败即门禁失败。

## BUG-PATTERN-07 —— 增量字段窄类型饱和

- **症状**：帧间空洞 > 65535ms 时 `dt_ms: u16` 静默饱和，帧时间轴与绝对时间戳的 `cam_keys` / `events` 永久错位。
- **根因**：用 `.min(u16::MAX)` 静默钳制，且同一份侧车里混用「相对增量」与「绝对时间戳」两套口径。
- **为什么常规审查漏掉**：常规 60s 局永远不会触发上限；只有构造 >65.5s 空洞才暴露。
- **防线**：红队 S4 断言「每个源帧都能在侧车时间轴上找到自己的绝对时间戳（±1ms）」。

## BUG-PATTERN-08 —— 定高布局只设 `min_height`

- **症状**：概览页 104px 微卡片被撑到 872px。
- **根因**：`Layout::bottom_up` / `ui.columns` 会吃掉剩余高度，只设 `min_height` 不等于定高。
- **为什么常规审查漏掉**：代码读起来「设了高度」，只有几何断言能发现实际分配高度。
- **防线**：`test_overview_bento_cards_keep_fixed_heights`（禁止删除）。

## BUG-PATTERN-09 —— 颜色透明度走线性空间预乘

- **症状**：低 alpha 颜色在深色底上被放大偏实，日历 / 徽章可读性失真。
- **根因**：`Color32::from_rgba_unmultiplied` 走线性空间预乘。
- **为什么常规审查漏掉**：纯数值代码审查无法发现色彩空间问题，只有截图 / 对比度断言能发现。
- **防线**：日历配色对比度单测 + 人工视觉清单（≤10 项，见 `QA_PLAN.md` §4.3）。

## BUG-PATTERN-10 —— 覆盖源码保留旧 mtime

- **症状**：用 zip / `cp -a` 覆盖源码后 Cargo 判定产物较新而跳过重编译，**测试假绿**。
- **根因**：构建系统按 mtime 判定是否需要重编。
- **为什么常规审查漏掉**：测试真的跑过了、真的全绿，缺陷在「跑的是旧二进制」。
- **防线**：门禁第 2 步在隔离 `CARGO_TARGET_DIR` 下强制重编，并显式打印 `rustc --version` 与目标三元组。

## BUG-PATTERN-11 —— 新增字段漏 `#[serde(default)]`

- **症状**：读取历史 `output/sessions/` 直接崩溃。
- **根因**：导出结构体新增字段未标注 `#[serde(default)]`，旧 JSON 缺字段即反序列化失败。
- **为什么常规审查漏掉**：新代码自产自销的 JSON 永远带全字段。
- **防线**：压测机「旧 JSON 缺字段」往返用例（缺 `is_beam_tracking_session` / `collider_kind` / `replay_file` 等）。

## BUG-PATTERN-12 —— 自动化 Agent 拉起真实 GUI

- **症状**：窗口创建在不可见沙盒桌面，且持续占用 `Local\KovaaksRoute3TelemetryMutex`，用户双击启动看不到窗口。
- **根因**：Agent 在隔离桌面用命令行拉起 `kovaaks-telemetry.exe`。
- **为什么常规审查漏掉**：进程确实起来了、退出码为 0。
- **防线**：门禁红线——只跑无头测试与软件光栅器截图；需要覆盖 `target\release` 时先 `Stop-Process` 再构建。

## BUG-PATTERN-13 —— 对跨 JSON 往返的 `f64` 做位级相等断言（**测试自身**的假红）

- **症状**：压测机断言 `duration_sec.to_bits()` 往返一致时失败，`left: 4629138193113522526 / right: 4629138193113522527`（差 1 ULP）。
- **根因**：`Cargo.toml` 中 `serde_json = "1.0"` 未启用 `float_roundtrip` 特性，反序列化 `f64` 允许 1 ULP 误差；写入侧（ryu）本身是往返安全的，偏差只出现在**读取侧**。
- **为什么常规审查漏掉**：把「序列化再反序列化」当成恒等变换是极自然的假设；偏差量级 1e-16，肉眼与任何阈值检查都看不见。
- **防线**：跨 JSON 往返的浮点字段一律用相对容差（`1e-9 * max(1, |v|)`）断言，整数 / 布尔 / 集合长度仍做严格相等；见 `tests/seed_mutation_stress_test.rs::assert_json_roundtrip`。

## BUG-PATTERN-14 —— 启发式回退缺少因果前置条件

- **症状**：未匹配官方成绩的 0 开火局报出 304 个击杀与 `avg_ttk_ms = 31.25`（QA-BUG-004）。
- **根因**：`detect_kills` 以「目标消失 / 血量归零」为击杀判据，但不校验该事件是否由玩家射击造成；`MAX_TRACKED_BOTS = 16` 的槽位更替被当成了击杀。
- **为什么常规审查漏掉**：所有真实对局都有开火，启发式在真实语料上「看起来总是对的」；零开火 / 密集多靶的组合只在合成语料中出现。
- **防线**：压测机统一不变量 `assert_no_kills_without_fire`（帧窗内 `shots_fired_total` 无增量且无 `lmb_pressed` ⇒ `kills_total == 0`），并覆盖「已匹配 / 未匹配官方成绩」两条路径。

## BUG-PATTERN-15 —— 不可逆降级判据缺少保守性守卫

- **症状**：6 段 20 发 20 ms burst + 段间 3 s 停火被判为连续光束，`shot_events` 被清空、四项逐发指标归零（QA-BUG-005）。
- **根因**：`detect_beam_tracking_session` 签名一（中位 ≤ 25 ms）/ 签名二（中位 ≤ 45 ms + 批量写入）命中即刻返回，**没有任何连续性守卫**；只有签名三叠加了覆盖率与断档占比守卫。
- **为什么常规审查漏掉**：判据在标定场景（SmoothBot / VT Controlsphere / Whisphere）上全部正确；缺陷只在「高频但有停顿」的组合工况出现，而这类对局的逐发数据**已经被销毁**，无法事后从产物反查。
- **防线**：每条不可逆降级判据必须配一对互为约束的用例 —— 探针（该降级的必须降级 / 不该降级的不得降级）+ 守卫（真实该降级的仍必须降级），见 `probe_high_freq_burst_with_pauses_must_not_be_beam` 与 `guard_continuous_high_freq_beam_must_still_be_beam`。

## BUG-PATTERN-16 —— 降级与成功共用同一返回值 + 外部文件「路径 / 编码 / 单位」假设未经真实数据校验

- **症状**：`.sce` 几何加载在「找不到文件 / 字节读不了 / 格式不认识 / 单位没换算」四种失败下全部返回同一个空 `Vec`，回放 3D 靶室无声退化为自适应靶室，或整体错位 N 倍（QA-BUG-001 / 002 / 003 / 006）。
- **根因**：① 用「空返回值」同时表达「成功但无内容」与「失败」，调用方无从区分；② 对外部文件的路径层级（内层数据根 vs `steamapps`）、编码（非 UTF-8 二进制头）、单位（头部 `MapScale`）全部按「自己写出去的格式」假设。
- **为什么常规审查漏掉**：单测与合成语料只走 happy path；空 `Vec` 不 panic、不报错、退出码为 0，只有用**真实安装目录 + 真实遥测世界坐标**交叉验证才会暴露。
- **防线**：解析类入口必须暴露可诊断的多态状态（`ScenarioMapStatus { Parsed, UnsupportedFormat, Empty, NotFound }`）；任何「坐标 / 单位 / 编码 / 路径层级」假设都要配一条真实语料回归用例：`sce_workshop_scenarios_must_be_reachable_by_production_lookup` / `sce_non_utf8_scenario_must_not_silently_lose_geometry` / `sce_all_map_data_files_must_not_silently_degrade` / `sce_fixtures_must_apply_map_scale`。

## BUG-PATTERN-17 —— 多入口局部维护选中态导致唯一标题与正文错配

- **症状**：目录 A 选中项目 X 后切到只含项目 Y 的目录 B，或删光全部遥测局后，历史页顶部唯一项目标题与趋势/PB 仍显示旧项目 X，而下方详情/报表已切到 Y 或空态。
- **根因**：切目录、删对局、重载列表、点选对局各自只更新 `selected_run_id` / `active_scenario_key` / `current_report` 的子集，且 `apply_new_data_save_dir` 绕过 `select_history_run` 直接 `load_session`；移除局头重复项目名后，滞留的 `active_scenario_key` 直接成为唯一可见标题的错误来源。
- **为什么常规审查漏掉**：单路径的「点选对局」与「初始化」逻辑均正常，只有跨「目录切换 / 全删回退」组合状态机才会暴露。
- **防线**：所有改变 `history_rows` 的入口统一收口到 `rebuild_history_rows -> app.rs::reconcile_history_selection`，由回归测试 `test_dir_switch_and_delete_all_reconcile_history_scenario_title` 锁定目录切换与空目录清零行为。

## BUG-PATTERN-18 —— 实心主题色硬编码白字与单测改写全局原子配色引发竞态

- **症状**：导航选中态硬编码 `Color32::WHITE` 导致冰青/浅色自定义主题对比度极低，经验亮度阈值给活力橙分白字（对比度 2.61:1）；同时对比度单测调用 `palette::install` 改写全局原子色，导致并行 `cargo test` 偶发互相污染。
- **根因**：前景色计算与生产绘制各写一套（`nav_icons.rs` 未接入 `on_accent_text`、`sens_lab.rs` 复制公式），且单测通过修改进程级全局状态验证纯颜色算法。
- **为什么常规审查漏掉**：默认主题 `AppleBlue` 下白字肉眼尚可，且单线程跑单测时全局改写不会暴露竞态。
- **防线**：统一使用纯函数 `theme.rs::palette::contrast_text_on(bg)` 与 `on_accent_text()`（按 WCAG 2.1 相对亮度选高对比前景），单测 `test_contrast_text_on_picks_higher_wcag_contrast_without_global_state` 直接传色测试，严禁触碰 `palette::install`。

## BUG-PATTERN-19 —— 无像素限宽手绘文本裁切与测试/生产分叉导致无头回归假绿

- **症状**：历史页长项目名按字符数截断后用 `layout_no_wrap` 仍宽过窄中央栏，将右侧下三角裁出视口；设置页预设卡说明在英文窄窗下穿过右侧「已启用」胶囊；同时 `nav_icons.rs` 测试专用函数与生产分叉、无头矩阵只用短名称 `"Pasu"` 测中心点而未校验可见性裁剪。
- **根因**：手绘 `Painter` 文本绕过 egui 容器自动换行/裁剪；测试图元断言仅检查总数且 `screenshot_gallery.rs` 仍引用旧版导航死代码。
- **为什么常规审查漏掉**：短名称测试、全帧总数断言和旧画廊全部通过，编译与单测均呈假绿。
- **防线**：手绘标题/卡片必须按 `ui.available_width()` 做像素省略或 `with_clip_rect`；无头文本断言结合 `rect.intersect(clip).is_positive()`；移除测试专用分叉函数并由 `test_long_scenario_trigger_clamps_to_narrow_width_and_popup_empty_states` 与 `nav_icons::tests::test_all_six_icons_render_shapes` 逐项验证边界。

---

## 新模式追加模板

```markdown
## BUG-PATTERN-xx —— <模式名>

- **症状**：
- **根因**：
- **为什么常规审查漏掉**：
- **防线**：（必须落到具体测试文件 / 门禁步骤 / 流程约束）
```
