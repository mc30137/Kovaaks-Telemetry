# 当前开发状态与换窗交接单（`NOW.md`）

> 仅在接续开发进度 / 排期 / 跨窗口交接时读取；每次可验收闭环后覆写为 ≤60 行短摘要。

---

## 1. 当前基线快照（2026-12-05）

- **当前分支基线**：`main`（已发布 **v1.3.2** 并完成 main 增量推送；远端 `origin/main` 为纯净开源提交 `00d5eea`，父提交 `93534f0`；本地 `main` 对应功能提交 `7d9a95f`）。
- **本轮合入（v1.3.2，读取链路加固）**：
  1. **进程层（`src/process/*` / `src/bin/dump_inspector.rs`）**：`offsets_cache.json` 增加 PE 构建指纹（`TimeDateStamp`/`SizeOfImage`）校验与关键类完整性断言；主程序与 dump-inspector 统一缓存加载/重建入口；挂载失败结构化归因 + 多候选 PID；`.text` 4MB 分块读取统计失败率；AOB 命中解引用校验；`ULevel::Actors` 偏移纳入反射。
  2. **采集层（`src/main.rs` / `memory_sampler.rs` / `perf_watcher.rs`）**：采样断流看门狗（约 3s 触发一次强制重反射，单进程生命周期限 1 次）；250ms 目录轮询不再覆盖其它诊断；FName 负缓存仅在确切解析成功时写入；计数器跨度 >64 字节安全回退独立读取。
  3. **游戏目录自动定位**：运行进程路径反推 → 设置持久化 → Steam 注册表 + `libraryfolders.vdf` → 盘符兜底，进程级缓存 15s；`perf_parser.py` 模板与工作区副本已同步并 `py_compile` 通过。
  4. **GUI（`app.rs` / `widgets.rs` / `onboarding.rs`）**：`CollectorDiagnostic` 扩展 `ReadStalled` 等运行期诊断横幅；空历史页改为实时状态引导页（快捷操作 + FAQ + 宽窄冒烟测试）。
- **残余风险加固（2026-12-05，已提交 `7d9a95f` 并随纯净提交 `00d5eea` 推送 main）**：
  1. `src/collector/perf_watcher.rs`：`enrich_from_stats_csv` 保留 `open_finished_score` 共享锁语义并改为原始字节读取 + `String::from_utf8_lossy` + UTF-8 BOM 剥离，避免非 UTF-8 场景名/靶标名导致整局 CSV 拒收。
  2. `src/process/ue4_reflection.rs`：`build_offset_registry` 将 `"Level"` 纳入 `target_classes` 并通过 `apply_level_class_offsets` 支持动态反射 `Level.Actors`（未暴露时保留默认 `0x98`）。
  3. `src/process/scanner.rs`：`read_pe_fingerprint` 在 `e_lfanew` 超出首个 4KB 页时自动二次读取 128 字节 NT 头并校验边界。
  4. `assets/ai_coach_template/recorder.py`（已同步 `output/ai coach/recorder.py`）：`.sync_memory.lock` 写入 `<pid> <ts>` 并增加 PID 存活探测与所属权释放校验，`_fire` 异常兜底释放锁。
  5. `src/gui/onboarding.rs` + `src/gui/app.rs`：新手引导遮罩改为 `Order::Background`、主卡片改为 `Order::Middle`（均 `movable(false)`），修复步骤 3 握法 `ComboBox`（`Order::Foreground`）被主卡片遮挡无法点击的问题，补充握法说明并在打开引导时关闭 AI 教练叠层。
- **自动化门禁（`--release --locked --offline`，`target\release` 已覆盖更新）**：
  - `cargo test`：**231 passed, 0 failed, 1 ignored**（195 lib + 12 main + 4 `perf_reconcile_test` + 14 `stash_pairing_test` + 6 `synthetic_replay_test`）。
  - `cargo build --release --locked --offline --bin kovaaks-telemetry --bin dump-inspector`：零警告、零错误；`py_compile` 与锁恢复冒烟测试通过。

## 2. 发布记录（v1.3.2，2026-12-05）

- **main 增量推送（2026-12-05）**：纯净提交 `00d5eea`（父 `93534f0`），仅含 6 个开源源码文件（+432/−37）：`assets/ai_coach_template/recorder.py`、`src/collector/perf_watcher.rs`、`src/gui/app.rs`、`src/gui/onboarding.rs`、`src/process/scanner.rs`、`src/process/ue4_reflection.rs`；本地对应提交 `7d9a95f`（含内部文档更新）。本次仅推送代码，未执行 GitHub Release 与二进制附件发布，`Cargo.toml` 版本仍为 `1.3.2`。

- **远端 `origin/main`**：`93534f0`（纯净树仅含开源文件，本次变更恰为 14 个文件 +1616/−334；不含 `output/`、内部文档与 `Gemini-源码审查包/`）。
- **Release**：<https://github.com/mc30137/Kovaaks-Telemetry/releases/tag/v1.3.2>
- **附件 SHA-256**（已与 GitHub 上传 digest 核对一致）：
  - `kovaaks-telemetry-windows-x64.zip`（14,564,255 B）= `AE136F5B4873CB4F07867259368C1E877150D3CF03FC7FB03CBC7DC46769E273`
  - `kovaaks-telemetry.exe`（19,317,755 B）= `D910F975561CB0B7A04B3B600132E146715A8F293D79F429C7838FA6BA0D87F3`
- **产物位置**：`dist\` 与 `target\release\` 均为 v1.3.2 最新成品；旧版 GUI 若在运行可在应用内点击检查更新升级。
- **工作区残留**：未跟踪 `Gemini-源码审查包/`（内部审查资料，未纳入提交与发布）；无残留 worktree / 后台进程。

## 3. 长期红线提醒

- 本地 `main` 与远端 `origin/main` 历史独立，**禁止直接 `git push origin main`**；发布走 `git commit-tree` + 纯净树流程（临时 `GIT_INDEX_FILE` + `read-tree origin/main` + `add` 变更文件 + `write-tree` + `commit-tree -p <远端头>`）。
- 严禁运行 `cargo update`；Agent 严禁在沙盒桌面直接启动 `kovaaks-telemetry.exe`（需要覆盖更新 `target\release` 时允许先 `Stop-Process -Name kovaaks-telemetry -Force` 关闭用户程序后再构建）。