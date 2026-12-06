# 当前开发状态与换窗交接单

## v1.3.5 发布完成（2026-12-06 晚）

- 今晚新增改动已随 v1.3.5 发布：武器计数器瞬时读失败 250ms 保持兜底（`weapon_counter_valid` / `weapon_actor_id` 帧字段）、Stats.csv 击杀时间表（`csv_kill_timestamps_ms` / `wall_end_epoch_ms` / `official_kills_verified`）、长预算时长核验（`duration_unverified`）、帧窗配对双计数＋墙钟结束锚点＋切分衔接合并、命中跨帧撕裂容忍、光束 `+2` 批写 `span == 2×事件数` 边界修复、跨断档位移不误判瞬移重生、报告非有限值清洗、会话与侧车原子写盘。
- AI 教练由模态升级为类历史双栏页面：左侧对局勾选边栏（搜索/状态/日期/类型筛选、批量勾选），右侧状态 KPI＋今日练习清单＋双通道导出工作台；全局一档省流（剥离 shot_events 与 576 格网格）／二档回放档位；支持单局/批量删除对局并同步账本，自动清理被拒绝的旧导出。
- 界面字体缩放：预设胶囊＋步进＋松手生效滑块，持久化 `telemetry_settings.json`，`Ctrl + / - / 0` 快捷键；切页与对局休眠清理二级弹窗瞬态。
- `ac_brief.py`、`kovaaks_mcp_server.py`、`offsets_cache.json` 同步更新；模板与工作区副本哈希一致。未增新依赖，新字段均带 serde 缺省。

## v1.3.5 GitHub 发布基线（2026-12-06）

- 远端 `main` 与标签 `v1.3.5` 均指向发布提交 `662a57d`（`feat(release): v1.3.5 武器计数器容错、击杀时间表对账、AI 教练双栏工作台与界面缩放`），父提交为 v1.3.4 发布提交 `335c401`；纯净树 91 文件，21 个变更文件与本地源码逐一哈希比对一致。
- Release：<https://github.com/mc30137/Kovaaks-Telemetry/releases/tag/v1.3.5>；附件 `kovaaks-telemetry-windows-x64.zip`（14,721,849 bytes，SHA-256 `7A8F730626ED0BE48FA30DBF2ADD54739733E9C206BFFA307C4D02E88B454A17`）与 `kovaaks-telemetry.exe`（20,111,138 bytes，SHA-256 `46B2C8617FFE80997F19811566257785B085E2BB49632628F90434E727B38A33`），远端附件大小已核验一致。
- 本地与远端 main 历史独立，发布沿用纯净树流程，不直接推送本地 main。下次发布以 `662a57d` 为父提交追加新的纯净树提交。

## 验收门禁（2026-12-06 晚实测）

- `cargo test`：**289 passed; 0 failed; 1 ignored**（246 lib 单元 + 19 main + 4 perf_reconcile + 14 stash_pairing + 6 synthetic_replay；忽略项为手工截图生成用例）。
- `cargo build --release` 主程序与 dump-inspector 双 bin 零警告（Windows GNU 离线锁版本）；`py -m py_compile` 模板＋工作区＋MCP 脚本全部通过。
- 发布打包走 `scripts/package_release.ps1`，dist 产物与独立 exe 附件均已刷新。

## 待办与残留状态

- 为覆盖构建已按 1.7.7 关闭用户运行中的 GUI（原 PID 48556），当前无 kovaaks-telemetry 进程；用户需自行重新启动。
- 尚待真实桌面人工验收：点击与光束各一局的显示、慢放跳点、真实握姿样本（v1.3.4 遗留）；v1.3.5 新增的 AI 教练双栏页、删除对局、字体缩放与计数器兜底实机表现。
- 功能分支 `codex/v1.3.4-analytics`（`5a3e997`）保留未删；v1.3.5 源码已提交本地 main 归档。
- 源码入口与文件路由见 PROJECT_INDEX.md。