# 开源发布准备清单

> **已归档（2026-11-30）**：本文是 2026-11-28 的发布前盘点。截至 v1.1.0，LICENSE、README 重写、Cargo 元数据、`.gitignore` 与 Release 打包均已完成，文中「当前完全没有 LICENSE」「仓库没有任何图片」等前提已过时。
> 仍具参考价值的未完成项：CI 配置与 Git 历史瘦身。仅作历史留档，执行前须重新核对现状。
>
> 目标：把当前「自用 + 本地 Agent 协作」的仓库，整理成可以给别人 clone / 使用的公开仓库。
> 盘点日期：2026-11-28 18:45
> 结论先行：**6.0 GB 里只有约 2.1 MB 应该进公开仓库**，其余是构建产物、个人对局数据和外包交接物。

---

## 0. 体积盘点：哪些是必需的

| 目录 / 文件 | 体积 | 性质 | 处理 |
| :--- | ---: | :--- | :--- |
| `target/` | **5.1 GB** | Cargo 构建产物（debug + release 两份） | 已在 `.gitignore`；`cargo clean` 可全额回收，发布无关 |
| `output/` | 57 MB | **个人对局数据**，83 个 JSON，最大单文件 2.4 MB | 移出版本库（见 §1.3） |
| `.git/` | 14 MB | 42 次提交历史，内含 12.6 MB 的 `output/` 快照 | 保留或重写，见 §4 |
| `Gemini-UI-上传包/` | 600 KB | 外包 UI 改版的 zip + patch | 不进仓库 |
| `.workbuddy/` | 24 KB | 本地 Agent 记忆与日志 | 不进仓库 |
| `src/` | 1.1 MB | 项目本体（39 个文件） | **保留** |
| `assets/` | 302 KB | AI Coach 模板，`include_str!` 编译期内嵌 | **保留**（运行时不需要分发） |
| `docs/` | 28 KB | 设计文档 | 保留，需脱敏 |
| `offsets_cache.json` | 478 KB | 运行时反射缓存，纯数值 | 保留（可重新生成，但带上开箱即用） |
| `Cargo.toml` / `Cargo.lock` | 71 KB | 依赖锁定 | **保留**（`Cargo.lock` 必须提交，二进制项目） |
| `README.md` / `AGENTS.md` | 44 KB | 说明 | README 重写；AGENTS 需脱敏 |

**需要上传的总量 ≈ 2.1 MB**（src 1.1M + assets 302K + offsets 478K + 文档 70K + 清单文件）。
所以答案是：**6 GB 里 99.9% 不是必需文件，`target/` 一个目录就占了 5.1 GB。**

附带说明：`target/` 里 debug 与 release 各一份，如果你只是自己用，`cargo clean` 立刻回收 5 GB（代价是下次构建要重编 3–6 分钟）。

---

## 1. 阻塞项（不做完不建议公开）

### 1.1 补 LICENSE（当前完全没有）

没有 LICENSE 的公开仓库，法律上默认「保留所有权利」——别人 fork 了也不能合法使用。必须选一个。

| 选项 | 适合场景 |
| :--- | :--- |
| **MIT**（推荐） | 最简、最通用，Rust 生态常见，使用者只需保留版权声明 |
| Apache-2.0 | 多一条专利授权与变更说明义务，企业更愿意用 |
| MIT + Apache-2.0 双许可 | Rust 生态惯例（使用者二选一），但要多两个文件、README 要写清楚 |
| AGPL-3.0 | 想强制衍生作品也开源；对工具类项目会劝退一部分使用者 |

### 1.2 脱敏：`AGENTS.md` 里有本机路径与用户名

共 8 处，全部集中在 `AGENTS.md`（`docs/` 与源码里干净）：

- `AGENTS.md:22` —— `%USERPROFILE%\.cargo\bin\cargo.exe`（**泄露 Windows 用户名**）
- `AGENTS.md:61`、`:124`、`:145`、`:220` —— `%WORKSPACE%\Kovaaks Telemetry-E`、`%WORKSPACE%\AI Coach`（暴露本地目录结构与合作方目录）
- `AGENTS.md:83`、`:103` —— `%STEAM_LIBRARY%\steamapps\...\FPSAimTrainer-Win64-Shipping.exe`（暴露 Steam 安装位置；这条本身不敏感，但应改成 `<SteamLibrary>` 占位）

处理建议：把 `AGENTS.md` 从仓库根移到 `docs/internal/AGENTS.dev.md` 并脱敏，或干脆不进公开仓库（它是给本地 Agent 的工作规范，对使用者价值低、对维护者是内部约定）。**若保留，务必先跑一遍 `grep -rn "<LOCAL_PROFILE>\|D:\\\\" --include=*.md .` 确认无残留。**

### 1.3 停止跟踪 `output/`（个人对局数据）

83 个文件、57 MB，内容是**你自己的练枪记录**（场景名、时间戳、成绩、命中分布）。公开后等于把训练日志连同作息一起发出去，而且会持续膨胀。

```bash
# 1) 移出版本库但保留磁盘文件
git rm -r --cached output
# 2) 写进 .gitignore（见 §2.2）
# 3) 提交
git commit -m "chore(repo): 停止跟踪个人对局数据 output/"
```

> 注意：这只影响未来的提交；历史里的 12.6 MB 快照仍在（见 §4）。若你希望仓库附带**示例数据**给使用者看效果，正确做法是单独放 `examples/` 目录，1–2 个脱敏后的会话，而不是整份 `output/`。

### 1.4 重写 README（当前是写给自己的）

现在的 README 假设读者已经知道 KovaaK's、已经装了 Rust、已经理解 Route 3。陌生人打开只会有三个问题：**这是什么、我能用吗、怎么跑起来**。公开版至少要有：

1. 一句话定位 + 一张界面截图（当前仓库**没有任何图片**，这是最影响 star 转化的一项）
2. 功能列表（500 Hz 内存采样 / 3D 靶面投影 / 7 Tab / AI Coach 衔接）
3. 环境要求：Windows 10/11 x64、KovaaK's（Steam 版）、Rust 工具链
4. 构建：
   - 通用（MSVC，大多数人有）：`cargo build --release --bin kovaaks-telemetry`
   - 本机特例（GNU）：需要 `rustup default stable-x86_64-pc-windows-gnu`，并说明 `Cargo.lock` 为何锁旧版本
5. 首次运行：需要 `offsets_cache.json` 与 `assets/`（后者编译期内嵌，不用分发）；再说清数据落在哪（`output/sessions/`、`telemetry_settings.json`）
6. AI Coach 工作区是怎么生成的（`ai coach/` 脚手架）
7. 免责声明（见 §1.5）
8. 许可证

### 1.5 免责与合规声明（这个项目必须写）

本工具会 `OpenProcess` + `ReadProcessMemory` 读取游戏进程内存。对 KovaaK's 这类**单机训练软件**通常无碍，但公开后一定会有人拿去问「能不能用在 XX 网游」，所以 README 必须明确：

- 仅支持 KovaaK's（Steam `FPSAimTrainer-Win64-Shipping.exe`，UE4.26），**不适用于任何带反作弊的多人游戏**；
- 全程只读，不写内存、不注入、不 Hook、不合成输入；不修改 `.perf` / `Stats.csv`；
- 使用风险自负，可能被部分杀毒软件误报（读进程内存是常见启发式特征）；
- 与 KovaaK's 官方无关。

---

## 2. 建议项（发布前顺手做完）

### 2.1 `Cargo.toml` 补元数据

当前只有 `name / version / edition / default-run / dependencies`，GitHub 与 crates.io 都不会识别。补：

```toml
description = "KovaaK's 只读内存遥测与瞄准生物力学分析（500Hz 采样 + 3D 靶面投影）"
license = "MIT"                       # 与 §1.1 的选择一致
repository = "https://github.com/<你>/<repo>"
keywords = ["kovaaks", "aim-trainer", "telemetry", "ue4", "egui"]
categories = ["games", "visualization"]
rust-version = "1.75"                 # 按实际最低可编译版本填
```

### 2.2 `.gitignore` 补全

现有规则只挡了 `/target/` 与编辑器垃圾。需要补：

```gitignore
# 个人运行数据与配置
/output/
/telemetry_settings.json

# 本地 Agent 协作产物
/.workbuddy/

# 外发交接包
/Gemini-UI-上传包/
*.zip
```

### 2.3 CI：至少保证别人 clone 下来能编译

`.github/workflows/ci.yml`，`windows-latest` + `cargo check` + `cargo test` 即可。注意：**GitHub runner 默认是 MSVC**，而本机是 GNU ——这反而是好事，等于免费帮你验证「公开用户能不能编过」。如果 MSVC 下报 `link` 错误（`#[link(name = "kernel32")]` 这类 extern 块），说明需要把 `Cargo.toml` 的 `windows-sys` 用法调整成纯 `windows-sys` 调用，不要保留手写 `#[link]`。

### 2.4 Release 打包

运行时只需要 **`kovaaks-telemetry.exe` + `offsets_cache.json`**（`assets/` 已 `include_str!` 编译进二进制）。建议打 zip：`kovaaks-telemetry-v1.0.0-win64.zip`，内含 exe、offsets_cache.json、README、LICENSE。

### 2.5 截图 / GIF

至少三张：7-Tab 主界面、靶面热力图、AI Coach 面板。放在 `docs/screenshots/`，README 里引用。这是公开仓库转化率最高的单项投入。

---

## 3. 可选（有精力再做）

- `.gitattributes`：`*.rs text eol=lf`、`*.bat text eol=crlf`，避免 Windows 换行噪音
- `CONTRIBUTING.md`：说明「本项目只支持 KovaaK's」「不接受写入内存类 PR」
- Issue 模板：Bug 报告要求附 `dump-inspector --once` 输出
- 仓库 Topics：`kovaaks` `aim-trainer` `telemetry` `rust` `egui`

---

## 4. 两个需要你拍板的决定

### 决定一：许可证选哪个

见 §1.1 表格。默认推荐 **MIT**。

### 决定二：42 次提交的历史怎么处理

| 方案 | 操作 | 优点 | 代价 |
| :--- | :--- | :--- | :--- |
| A. 保留历史 | 只做 `git rm --cached output` | 保留开发轨迹，最省事 | 仓库仍带 12.6 MB 个人对局快照，clone 变慢；`AGENTS.md` 的旧版本仍含用户名 |
| B. 重写历史 | `git filter-repo --path output --invert-paths` 后再强推 | 仓库干净（约 2 MB） | 所有 commit hash 改变；需 `pip install git-filter-repo`；操作前必须备份 |
| C. 全新起点 | `git checkout --orphan public` + 单次初始提交 | 最干净，最适合"第一次开源" | 丢失全部历史，之后无法回溯旧实现 |

我的建议：**B**。42 次提交的开发轨迹对使用者有价值（能看出设计演进），而 `output/` 与用户名又确实不该带出去，重写一次刚好两头兼顾。若你觉得历史无所谓，C 更简单。

---

## 5. 执行清单（复制即用）

```powershell
# 0) 先备份（重写历史前必做）
git clone --mirror . ..\kovaaks-backup.git

# 1) 脱敏：手工改 AGENTS.md 的 8 处路径；或直接移出仓库
#    grep -rn "<LOCAL_PROFILE>\|D:\\\\" --include=*.md .   # 复查

# 2) 停止跟踪个人数据
git rm -r --cached output
# 编辑 .gitignore（§2.2），然后
git add .gitignore
git commit -m "chore(repo): 停止跟踪个人对局数据，补全 gitignore"

# 3)（可选，方案 B）重写历史剥离 output
pip install git-filter-repo
git filter-repo --path output --invert-paths
# 之后需要重新添加 remote 并强推：
# git remote add origin https://github.com/<你>/<repo>.git
# git push -u origin main --force

# 4) 补 LICENSE / README / Cargo.toml 元数据
# 5) 建仓库、推第一版、打 tag
git tag -a v1.0.0 -m "首个公开版本"
git push origin v1.0.0
```

---

## 6. 顺手发现的一个工程问题（与发布相关）

`output/sessions/2026-11-22/VT_Controlsphere_*.json` 单局 **2.4 MB**，原因是 `shot_events` 高达 **5966 条**（部分场景把连续射击的每一发都记了）。

这对公开版有两个影响：

1. 使用者跑几局就会发现磁盘暴涨（单局 2.4 MB，一小时能到几十 MB）；
2. 任务包 I 里给 `trace` 算的字节预算（按 500 发估算 ≈ 144 KB）在 5966 发的会话上会变成 **1.7 MB 额外 JSON**，`shots.jsonl` 会到 5 MB 级。

建议在任务包 I 里补一条约束：**`shot_events` 超过 1500 条时按等距抽样落盘，并在 `SessionMeta` 记 `shot_events_total` 与 `shot_events_sampled`**（参照 AimTrace `TraceAnalysis.cs:379-395` 的 `MaximumClickPlots` 抽样做法），否则公开版会背上一个「跑一局 5 MB」的名声。
