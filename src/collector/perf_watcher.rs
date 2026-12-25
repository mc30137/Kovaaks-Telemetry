use crate::types::{OfficialPerfSummary, WorldFrameSnapshot};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) mod chart_clock;
mod pb_rules;
use chart_clock::PerfChartEvidence;
pub(crate) use chart_clock::{PerfChartBin, PerfMergedCountCandidate};

type GameDirLookup = Option<(Instant, Option<PathBuf>)>;
static DETECTED_GAME_DIR_CACHE: OnceLock<Mutex<GameDirLookup>> = OnceLock::new();
const GAME_DIR_MISS_RETRY_TTL: Duration = Duration::from_secs(15);

pub const DEFAULT_KOVAAK_PERF_DIR: &str =
    r"C:\Program Files (x86)\Steam\steamapps\common\FPSAimTrainer\FPSAimTrainer\performances";
pub const DEFAULT_KOVAAK_STATS_DIR: &str =
    r"C:\Program Files (x86)\Steam\steamapps\common\FPSAimTrainer\FPSAimTrainer\stats";

/// 解析 Steam `libraryfolders.vdf` 文本中的全部 `"path"` 库根目录（跳过无效转义）。
pub fn parse_steam_library_folders(vdf_content: &str) -> Vec<PathBuf> {
    let mut libs = Vec::new();
    for line in vdf_content.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !lower.starts_with("\"path\"") {
            continue;
        }
        let rest = trimmed[6..].trim();
        if let Some(stripped) = rest.strip_prefix('"') {
            if let Some(end_idx) = stripped.find('"') {
                let raw = stripped[..end_idx].replace("\\\\", "\\");
                if !raw.trim().is_empty() {
                    let pb = PathBuf::from(raw.trim());
                    if !libs.contains(&pb) {
                        libs.push(pb);
                    }
                }
            }
        }
    }
    libs
}

/// 判断给定目录（或其 `FPSAimTrainer` 子目录）是否为有效的 KovaaK's 数据目录（含 `performances` 或 `stats`）。
pub fn is_valid_kovaaks_game_dir(candidate: &Path) -> bool {
    check_fps_aim_trainer_dir(candidate).is_some()
}

/// 从运行中的 `FPSAimTrainer-Win64-Shipping.exe` 完整路径向上反推包含 `performances` / `stats` 的游戏数据目录。
///
/// 典型路径：`...\FPSAimTrainer\FPSAimTrainer\Binaries\Win64\FPSAimTrainer-Win64-Shipping.exe`
/// 向上逐级检查最多 4 层祖先目录，返回首个命中 `performances` 或 `stats` 的标准目录。
pub fn game_dir_from_exe_path(exe_path: &Path) -> Option<PathBuf> {
    let mut cur = exe_path.parent()?;
    for _ in 0..4 {
        if let Some(found) = check_fps_aim_trainer_dir(cur) {
            return Some(found);
        }
        cur = cur.parent()?;
    }
    None
}

/// 解析 `reg.exe query` 输出中的 `REG_SZ` 字符串值，并将 Steam 常见的 `/` 斜杠规整为 `\`。
pub fn parse_reg_query_sz_value(stdout: &str, value_name: &str) -> Option<String> {
    let needle_name = value_name.to_ascii_lowercase();
    for line in stdout.lines() {
        let lower = line.to_ascii_lowercase();
        if !lower.contains(&needle_name) {
            continue;
        }
        if let Some(idx) = lower.find("reg_sz") {
            let val = line[idx + "reg_sz".len()..].trim();
            if !val.is_empty() {
                return Some(val.replace('/', "\\"));
            }
        }
    }
    None
}

#[cfg(windows)]
fn query_steam_roots_from_registry() -> Vec<PathBuf> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let queries = [
        (r"HKCU\Software\Valve\Steam", "SteamPath"),
        (r"HKLM\SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath"),
    ];
    let mut out = Vec::new();
    for (key, val_name) in queries {
        let Ok(res) = Command::new("reg.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["query", key, "/v", val_name])
            .output()
        else {
            continue;
        };
        if !res.status.success() {
            continue;
        }
        let stdout = String::from_utf8_lossy(&res.stdout);
        if let Some(raw) = parse_reg_query_sz_value(&stdout, val_name) {
            let p = PathBuf::from(raw);
            if p.is_dir() && !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

#[cfg(not(windows))]
fn query_steam_roots_from_registry() -> Vec<PathBuf> {
    Vec::new()
}

fn is_fps_aim_trainer_data_root(dir: &Path) -> bool {
    dir.join("performances").is_dir()
        || dir.join("stats").is_dir()
        || dir
            .join("Binaries")
            .join("Win64")
            .join("FPSAimTrainer-Win64-Shipping.exe")
            .is_file()
        || (dir.join("Saved").is_dir() && dir.join("Content").is_dir())
}

fn check_fps_aim_trainer_dir(candidate: &Path) -> Option<PathBuf> {
    let nested = candidate.join("FPSAimTrainer");
    // 先检查嵌套的内层 FPSAimTrainer（Steam 顶层目录常为 steamapps/common/FPSAimTrainer）
    if is_fps_aim_trainer_data_root(&nested) {
        return Some(nested);
    }
    if is_fps_aim_trainer_data_root(candidate) {
        return Some(candidate.to_path_buf());
    }
    None
}

fn search_kovaaks_in_steam_libs(steam_libs: &[PathBuf]) -> Option<PathBuf> {
    for lib in steam_libs {
        let c1 = lib
            .join("steamapps")
            .join("common")
            .join("FPSAimTrainer")
            .join("FPSAimTrainer");
        if let Some(found) = check_fps_aim_trainer_dir(&c1) {
            return Some(found);
        }
        let c2 = lib.join("common").join("FPSAimTrainer").join("FPSAimTrainer");
        if let Some(found) = check_fps_aim_trainer_dir(&c2) {
            return Some(found);
        }
    }
    None
}

/// 自动探测本机 KovaaK's (`FPSAimTrainer`) 游戏子目录（无个人硬编码盘符依赖）。
///
/// 探测优先级：
/// 1. 环境变量 `KOVAAKS_GAME_DIR`；
/// 2. 进程级内存缓存（命中后校验有效即返回，未命中则缓存 15s 防 500Hz/UI 热路径重复扫描）；
/// 3. Windows 注册表 Steam 安装根目录及 `libraryfolders.vdf`（命中即提前返回，不再遍历盘符）；
/// 4. 注册表未命中时才遍历 Windows `C`..`Z` 盘符下的常见 Steam 安装目录。
pub fn detect_kovaaks_game_dir() -> Option<PathBuf> {
    if let Ok(env_path) = std::env::var("KOVAAKS_GAME_DIR") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            if let Some(found) = check_fps_aim_trainer_dir(Path::new(trimmed)) {
                return Some(found);
            }
        }
    }

    let cache_mutex = DETECTED_GAME_DIR_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache_mutex.lock() {
        if let Some((ts, ref cached)) = *guard {
            if cached.as_deref().is_some_and(is_valid_kovaaks_game_dir) {
                return cached.clone();
            }
            if cached.is_none() && ts.elapsed() < GAME_DIR_MISS_RETRY_TTL {
                return None;
            }
        }
    }

    fn push_steam_root(steam_libs: &mut Vec<PathBuf>, sr: PathBuf) {
        if !sr.is_dir() {
            return;
        }
        if !steam_libs.contains(&sr) {
            steam_libs.push(sr.clone());
        }
        let vdf = sr.join("steamapps").join("libraryfolders.vdf");
        if let Ok(content) = fs::read_to_string(&vdf) {
            for lib in parse_steam_library_folders(&content) {
                if !steam_libs.contains(&lib) {
                    steam_libs.push(lib);
                }
            }
        }
    }

    let mut steam_libs: Vec<PathBuf> = Vec::new();

    // 优先读取 Windows 注册表记录的 Steam 安装根目录，命中即提前返回，免去 C..Z 盘符遍历
    for reg_root in query_steam_roots_from_registry() {
        push_steam_root(&mut steam_libs, reg_root);
    }
    if let Some(found) = search_kovaaks_in_steam_libs(&steam_libs) {
        if let Ok(mut guard) = cache_mutex.lock() {
            *guard = Some((Instant::now(), Some(found.clone())));
        }
        return Some(found);
    }

    for drv in 'C'..='Z' {
        let root = PathBuf::from(format!("{}:\\", drv));
        if !root.exists() {
            continue;
        }
        for sub in [
            r"Program Files (x86)\Steam",
            r"Program Files\Steam",
            "Steam",
            "STEAM",
            r"Games\Steam",
            "SteamLibrary",
        ] {
            push_steam_root(&mut steam_libs, root.join(sub));
        }
    }

    let result = search_kovaaks_in_steam_libs(&steam_libs);
    if let Ok(mut guard) = cache_mutex.lock() {
        *guard = Some((Instant::now(), result.clone()));
    }
    result
}

/// 解析用于官方历史只读扫描的 `(performances, stats)` 目录对。
///
/// 优先使用显式传入的 `custom_game_dir`，未提供或无效时回退 `detect_kovaaks_game_dir()`；
/// 仅当 `performances` 或 `stats` 至少有一个存在时返回 `Some((perf_dir, stats_dir))`。
pub fn resolve_kovaaks_score_dirs(custom_game_dir: Option<&Path>) -> Option<(PathBuf, PathBuf)> {
    let resolved = custom_game_dir
        .and_then(check_fps_aim_trainer_dir)
        .or_else(detect_kovaaks_game_dir)?;
    let perf_dir = resolved.join("performances");
    let stats_dir = resolved.join("stats");
    if perf_dir.is_dir() || stats_dir.is_dir() {
        Some((perf_dir, stats_dir))
    } else {
        None
    }
}

/// Stats.csv 可能比同局 `.perf` 早约 1ms 落盘（见 AGENTS.md 瓶颈 1）。
/// 发现新 CSV 后先等待该宽限期，让 `.perf` 有机会先被解析，避免提前排空环形缓冲。
const CSV_PERF_GRACE: Duration = Duration::from_secs(3);

/// 等待配套 `Stats.csv` 落盘/释放写句柄的宽限期，补读暂停次数与暂停时长；
/// 超时不阻塞只配置了 `.perf` 导出的对局结算与回合顺序。
const COMPANION_CSV_GRACE: Duration = Duration::from_millis(750);

/// stash 直接匹配官方开火数时允许的最大暂存年龄（毫秒）。
/// 覆盖 `.perf` 延迟落盘与快速重开场景；超过该年龄仍走完整选择流程。
const STASH_DIRECT_MAX_AGE_MS: f64 = 15_000.0;

/// stash 超过环形缓冲覆盖时长（120s）后视为孤儿，直接丢弃，防止污染后续回合。
const STASH_EXPIRE_MS: f64 = 120_000.0;

/// stash 与 ring 合并时允许的最大时间空洞（毫秒）。
/// 用于修复采样中途断流（如 Bot 句柄短暂丢失）导致同一回合被拆成两段的情形。
const MERGE_MAX_GAP_MS: f64 = 30_000.0;

/// 遥测开火数与官方汇总的可接受边界误差（±1 发，见任务包 A 验收口径）。
const SHOT_TOLERANCE: u32 = 1;

/// `.perf` 回合结束时刻与帧窗时间范围的匹配容差（毫秒）。
///
/// 帧窗末端是该回合的最后一帧，`.perf` 记录的回合结束时刻为「开始时刻 + 官方时长」，
/// 两者通常相差 1–3s（含结算界面停顿与帧窗切片），留 5s 余量。
const PERF_WINDOW_TOLERANCE_MS: u64 = 5_000;

/// 无法从 `.perf` 取得时间锚点时的兜底邻近窗口（毫秒）：
/// 只与「最近 30s 内结束」的候选做时间邻近比较，避免把很久以前的回合误判为邻近。
const PERF_ANCHOR_FALLBACK_MS: u64 = 30_000;

/// 计数器回落确认窗口（毫秒）：回落需持续该时长仍未恢复，才判定为真实的回合重置。
///
/// 单帧误读（如 `5601 → 0 → 5601`）会在该窗口内恢复，从而不被误判为重置、不切分回合；
/// 取值 30ms（约 15 帧 @500Hz）足以跨越一次抖动，且不会明显延迟新回合的计时起点。
const RESET_CONFIRM_MS: f64 = 30.0;

/// 计数器回落状态机的判定结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CounterDropOutcome {
    /// 本帧未观测到回落，且没有待确认的回落
    Idle,
    /// 已观测到回落，正在等待确认窗口（暂不切分）
    Pending,
    /// 计数器恢复到回落前水平：判定为单帧误读抖动
    Recovered { prev_value: u32 },
    /// 回落持续超过确认窗口：判定为真实的回合重置
    Confirmed { reset_t_ms: f64, prev_value: u32 },
}

/// 计数器回落确认状态机（纯逻辑，不依赖进程句柄，便于单元测试）。
///
/// 背景：`ShotsFiredThisSession` 由游戏引擎异步写入，偶发单帧误读会让
/// `shots_fired_total` 瞬时回落。旧实现只要看到回落就立即排空环形缓冲并切分回合，
/// 一旦误读就会把同一局切碎成数十帧的短窗（实机出现过 45 帧 / `span=0` 的废导出）。
/// 本状态机要求回落**持续**超过 `RESET_CONFIRM_MS` 才确认，期间恢复则判定为抖动。
#[derive(Debug, Clone, Copy, Default)]
pub struct CounterDropGuard {
    /// 待确认回落的起始毫秒数与回落前的开火、命中高水位。
    pending: Option<(f64, (u32, u32))>,
}

impl CounterDropGuard {
    /// 推进状态机：`current` 为本帧累计开火数，`prev` 为上一帧累计开火数。
    pub fn observe(&mut self, timestamp_ms: f64, current: u32, prev: u32) -> CounterDropOutcome {
        self.observe_counts(timestamp_ms, (current, 0), (prev, 0))
    }

    /// 两项计数均恢复至回落前的水平，才判作抖动。
    pub fn observe_counts(
        &mut self,
        timestamp_ms: f64,
        current: (u32, u32),
        prev: (u32, u32),
    ) -> CounterDropOutcome {
        if let Some((reset_t_ms, baseline)) = self.pending {
            let prev_value = baseline.0;
            if current.0 >= baseline.0 && current.1 >= baseline.1 {
                // 已恢复到回落前水平 => 单帧误读
                self.pending = None;
                return CounterDropOutcome::Recovered { prev_value };
            }
            if timestamp_ms - reset_t_ms >= RESET_CONFIRM_MS {
                self.pending = None;
                return CounterDropOutcome::Confirmed {
                    reset_t_ms,
                    prev_value,
                };
            }
            return CounterDropOutcome::Pending;
        }

        if current.0 < prev.0 || current.1 < prev.1 {
            self.pending = Some((timestamp_ms, prev));
            return CounterDropOutcome::Pending;
        }
        CounterDropOutcome::Idle
    }

    /// 是否存在待确认的回落（供诊断用）。
    pub fn has_pending(&self) -> bool {
        self.is_pending()
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// 返回当前待确认回落发生帧的单调时间戳（ms）。
    pub fn pending_reset_t_ms(&self) -> Option<f64> {
        self.pending.map(|(t, _)| t)
    }

    /// 清空待确认回落状态（例如确认窗内 `.perf` 提前排空缓冲后复位）。
    pub fn clear(&mut self) {
        self.pending = None;
    }
}

/// 按计数器回落发生时刻 `reset_t_ms` 切分帧窗，返回 `(上一回合已结束帧, 新回合帧)`。
///
/// 必须严格使用 `timestamp_ms < reset_t_ms`：因为 `reset_t_ms` 是已经读到较低
/// `shots_fired_total` 的那一帧（属于新回合首帧），并在 `observe` 之后入缓冲；
/// 若误用 `<=`，会把归零帧划入上一回合末尾，导致 `span_shots` 计算成 `0`。
pub fn split_frames_at_reset(
    drained: Vec<WorldFrameSnapshot>,
    reset_t_ms: f64,
) -> (Vec<WorldFrameSnapshot>, Vec<WorldFrameSnapshot>) {
    drained
        .into_iter()
        .partition(|f| f.timestamp_ms < reset_t_ms)
}

/// 一局完成后的待对账帧窗（结构化候选）。
///
/// 相比旧实现的 `(i64, Vec<WorldFrameSnapshot>)`，额外记录**墙钟时间窗**与**计数器跨度**，
/// 使 `.perf` 到达时可以按「时间窗重叠 + 开火数亲和度」择取，而不是盲目 FIFO 取队首——
/// 后者一旦遇到「中途退出、没有生成 `.perf` 的废局」就会让此后每次配对整体错位一轮。
#[derive(Debug, Clone)]
pub struct CompletedRoundFrames {
    /// 入队时刻的 QPC ticks（保留原有年龄语义，供 `stash_matches_perf` 使用）。
    pub queued_ticks: i64,
    /// 该回合的全部帧（按时间升序）。
    pub frames: Vec<WorldFrameSnapshot>,
    /// 帧窗起始墙钟时间（Unix epoch 毫秒）。
    pub window_start_epoch_ms: u64,
    /// 帧窗结束墙钟时间（Unix epoch 毫秒）。
    pub window_end_epoch_ms: u64,
    /// 计数器跨度（末帧 − 首帧，口径与 `span_shots` 一致）。
    pub counter_fired_span: u32,
    pub counter_hit_span: u32,
    pub start_cm360: Option<f32>,
    pub first_fired: u32,
    pub last_fired: u32,
    pub first_hit: u32,
    pub last_hit: u32,
    monotone: bool,
}

impl CompletedRoundFrames {
    /// 由帧窗与守护进程启动时的墙钟锚点构造候选。
    ///
    /// `frame.timestamp_ms` 是「守护进程启动以来的单调毫秒」，因此
    /// `墙钟 = daemon_start_epoch_ms + timestamp_ms`。
    pub fn new(queued_ticks: i64, frames: Vec<WorldFrameSnapshot>, daemon_start_epoch_ms: u64) -> Self {
        let to_epoch = |f: &WorldFrameSnapshot| -> u64 {
            daemon_start_epoch_ms.saturating_add(f.timestamp_ms.max(0.0) as u64)
        };
        let window_start_epoch_ms = frames.first().map(to_epoch).unwrap_or(daemon_start_epoch_ms);
        let window_end_epoch_ms = frames.last().map(to_epoch).unwrap_or(daemon_start_epoch_ms);
        let mut valid = frames.iter().filter(|f| f.weapon_counter_valid);
        let first = valid.next();
        let (first_fired, first_hit) = first
            .map(|f| (f.shots_fired_total, f.shots_hit_total))
            .unwrap_or_default();
        let mut last = (first_fired, first_hit);
        let mut monotone = first.is_some();
        for f in valid {
            let current = (f.shots_fired_total, f.shots_hit_total);
            monotone &= current.0 >= last.0
                && current.1 >= last.1
                && first.is_some_and(|start| f.weapon_actor_id == start.weapon_actor_id);
            last = current;
        }
        let (last_fired, last_hit) = last;
        Self {
            queued_ticks,
            frames,
            window_start_epoch_ms,
            window_end_epoch_ms,
            counter_fired_span: last_fired.saturating_sub(first_fired),
            counter_hit_span: last_hit.saturating_sub(first_hit),
            start_cm360: None,
            first_fired,
            first_hit,
            last_fired,
            last_hit,
            monotone,
        }
    }

    /// 帧窗结束至今的年龄（毫秒），用于过期淘汰。
    pub fn age_ms(&self, now_epoch_ms: u64) -> u64 {
        now_epoch_ms.saturating_sub(self.window_end_epoch_ms)
    }
}

/// 解析 ISO-8601 UTC 时间戳（`YYYY-MM-DDTHH:MM:SS[.fff]Z`）为 Unix epoch 毫秒。
///
/// 仅覆盖 `.perf` 契约要求的格式（任务包 A：标准 ISO-8601 UTC 字符串）：
/// 允许 `T` 或空格分隔、允许小数秒与结尾 `Z`、允许结尾 `+00:00` 形式的零时区后缀。
/// 解析失败返回 `None`，由调用方退化为「当前墙钟」锚点。
///
/// 不引入 `chrono` / `time`：内部使用 Howard Hinnant 的 civil-from-days 逆算法，
/// 纯整数运算，无时区数据库依赖。
pub fn parse_iso8601_epoch_ms(s: &str) -> Option<u64> {
    crate::timestamp::parse_perf_utc_ms(s)
}

/// 从官方汇总推算该回合的结束时刻（Unix epoch 毫秒）。
///
/// 优先采用采集时记录的真实结束时刻。旧短局仅在没有长预算时回退到开始时间加墙钟跨度。
pub fn perf_end_epoch_ms(perf: &OfficialPerfSummary) -> Option<u64> {
    if let Some(end) = perf.wall_end_epoch_ms.and_then(|ms| u64::try_from(ms).ok()) {
        return Some(end);
    }
    let start = parse_iso8601_epoch_ms(&perf.timestamp_utc)?;
    let pause = perf.pauses.map_or(0.0, |(_, sec)| sec);
    let active = if is_usable_csv_duration(perf.csv_wall_duration_sec) {
        perf.csv_wall_duration_sec
    } else if perf.duration_sec <= 300.0 && perf.scenario_budget_sec <= 300.0 {
        perf.duration_sec
    } else {
        return None;
    };
    let wall = active + pause;
    (wall.is_finite() && wall > 0.0).then(|| start.saturating_add((wall * 1000.0).round() as u64))
}

/// 淘汰过期候选（帧窗结束至今超过 `STASH_EXPIRE_MS`），返回被淘汰的数量。
pub fn prune_expired_rounds(
    queue: &mut VecDeque<CompletedRoundFrames>,
    now_epoch_ms: u64,
) -> usize {
    let before = queue.len();
    queue.retain(|c| c.age_ms(now_epoch_ms) <= STASH_EXPIRE_MS as u64);
    before - queue.len()
}

/// 按帧窗起始墙钟时间升序插入候选（队列最多 3 项，插入排序足够）。
pub fn insert_round_sorted(queue: &mut VecDeque<CompletedRoundFrames>, item: CompletedRoundFrames) {
    let pos = queue
        .iter()
        .position(|c| c.window_start_epoch_ms > item.window_start_epoch_ms)
        .unwrap_or(queue.len());
    queue.insert(pos, item);
}

/// 旧调用只提供开火数；实机配对同时传入官方开火和命中数。
pub struct PairingCounts {
    fired: u32,
    hit: Option<u32>,
}

impl From<u32> for PairingCounts {
    fn from(fired: u32) -> Self {
        Self { fired, hit: None }
    }
}

impl From<(u32, u32)> for PairingCounts {
    fn from((fired, hit): (u32, u32)) -> Self {
        Self {
            fired,
            hit: Some(hit),
        }
    }
}

/// 先限制墙钟邻域，再比较开火与命中跨度之差；同分时取结束时刻更近的候选。
pub fn select_round_index_for_perf(
    candidates: &[CompletedRoundFrames],
    counts: impl Into<PairingCounts>,
    end: Option<u64>,
    now: u64,
) -> Option<usize> {
    let counts = counts.into();
    candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.starts_after_perf(end))
        .min_by_key(|(_, c)| c.pairing_rank(counts.fired, counts.hit, end, now))
        .map(|(i, _)| i)
}

impl CompletedRoundFrames {
    /// 成绩可以迟到，整段帧窗却不可能在本局结束的容差之外才开始。
    pub fn starts_after_perf(&self, end: Option<u64>) -> bool {
        end.is_some_and(|t| self.window_start_epoch_ms > t.saturating_add(PERF_WINDOW_TOLERANCE_MS))
    }

    /// 两段同枪单调帧窗的衔接点，联合跨度须与官方两项计数吻合。
    pub fn continuation_error(&self, live: &Self, fired: u32, hit: u32) -> Option<u64> {
        let a = self.frames.iter().rfind(|f| f.weapon_counter_valid)?;
        let b = live.frames.iter().find(|f| f.weapon_counter_valid)?;
        let gap = b.timestamp_ms - a.timestamp_ms;
        if !self.monotone
            || !live.monotone
            || gap <= 0.0
            || gap > MERGE_MAX_GAP_MS
            || a.weapon_actor_id != b.weapon_actor_id
            || self.last_fired > live.first_fired
            || self.last_hit > live.first_hit
        {
            return None;
        }
        let df = (live.last_fired - self.first_fired).abs_diff(fired);
        let dh = (live.last_hit - self.first_hit).abs_diff(hit);
        (df <= SHOT_TOLERANCE && dh <= SHOT_TOLERANCE).then_some(u64::from(df) + u64::from(dh))
    }

    pub fn pairing_rank(
        &self,
        fired: u32,
        hit: Option<u32>,
        end: Option<u64>,
        now: u64,
    ) -> (bool, u64, u64, std::cmp::Reverse<u64>) {
        let near = match end {
            Some(t) => {
                !self.starts_after_perf(end)
                    && t <= self
                        .window_end_epoch_ms
                        .saturating_add(PERF_WINDOW_TOLERANCE_MS)
            }
            None => self.age_ms(now) <= PERF_ANCHOR_FALLBACK_MS,
        };
        let error = |f: u32, h: u32| {
            u64::from(f.abs_diff(fired)) + u64::from(hit.map_or(0, |v| h.abs_diff(v)))
        };
        // 同等误差时优先直接覆盖完整计数跨度的帧窗。
        let mut diff = 2 * error(self.counter_fired_span, self.counter_hit_span);
        if self.monotone
            && self.first_fired > 0
            && self.last_fired.abs_diff(fired) <= SHOT_TOLERANCE
            && hit.is_none_or(|h| self.last_hit.abs_diff(h) <= SHOT_TOLERANCE)
        {
            diff = diff.min(2 * error(self.last_fired, self.last_hit) + 1);
        }
        (
            !near,
            diff,
            self.window_end_epoch_ms.abs_diff(end.unwrap_or(now)),
            std::cmp::Reverse(self.window_end_epoch_ms),
        )
    }
}

struct PendingPerformance {
    round_id: String,
    csv_path: PathBuf,
    summary: OfficialPerfSummary,
    first_seen: Instant,
}

pub struct PerfWatcher {
    pub perf_dir: PathBuf,
    pub stats_dir: PathBuf,
    known_perfs: HashSet<PathBuf>,
    known_csvs: HashSet<PathBuf>,
    pending_perfs: VecDeque<PendingPerformance>,
    /// 已发现但尚未等到配对 `.perf` 的 Stats.csv 及其首次发现时刻（用于宽限期判定）。
    pending_csvs: HashMap<PathBuf, Instant>,
    /// 已经走 CSV 兜底导出过的 Stats.csv。若其 `.perf` 迟到，不再二次导出，
    /// 防止迟到 perf 错误消费下一回合的 stash。
    fallback_done_csvs: HashSet<PathBuf>,
    csv_grace: Duration,
}

impl PerfWatcher {
    pub fn new() -> Self {
        Self::from_game_dir(detect_kovaaks_game_dir().as_deref())
    }

    /// 根据显式提供的 KovaaK's 游戏目录（或自动探测结果）构造监听器。
    pub fn from_game_dir(game_dir: Option<&Path>) -> Self {
        if let Some(dir) = game_dir.and_then(check_fps_aim_trainer_dir) {
            Self::with_dirs(dir.join("performances"), dir.join("stats"), CSV_PERF_GRACE)
        } else {
            Self::with_dirs(
                PathBuf::from(DEFAULT_KOVAAK_PERF_DIR),
                PathBuf::from(DEFAULT_KOVAAK_STATS_DIR),
                CSV_PERF_GRACE,
            )
        }
    }

    /// 可注入目录与 CSV 宽限期的构造器（便于单元/集成测试使用临时目录）。
    pub fn with_dirs(perf_dir: PathBuf, stats_dir: PathBuf, csv_grace: Duration) -> Self {
        let known_perfs = Self::list_files(&perf_dir, ".perf");
        let known_csvs = Self::list_files(&stats_dir, "Stats.csv");
        Self {
            perf_dir,
            stats_dir,
            known_perfs,
            known_csvs,
            pending_perfs: VecDeque::new(),
            pending_csvs: HashMap::new(),
            fallback_done_csvs: HashSet::new(),
            csv_grace,
        }
    }

    fn list_files(dir: &Path, suffix: &str) -> HashSet<PathBuf> {
        let mut set = HashSet::new();
        if let Ok(rd) = fs::read_dir(dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    if name.ends_with(suffix) {
                        set.insert(p);
                    }
                }
            }
        }
        set
    }

    /// 从文件名提取回合标识（stem）。使用精确后缀剥离，避免 `trim_end_matches`
    /// 按字符集裁剪导致场景名尾部字符（如 'e'/'c'）被误删、CSV 配对失败。
    fn stem_of(file_name: &str, suffix: &str) -> String {
        file_name
            .strip_suffix(suffix)
            .unwrap_or(file_name)
            .to_string()
    }

    /// 轮询自上次调用以来新落盘的 `.perf` / `Stats.csv`，按时间顺序返回全部新回合汇总。
    ///
    /// 修复要点（任务包 A / 瓶颈 1）：
    /// 1. 旧实现只处理最新一个 `.perf` 却把其余新文件全部标记为已知，快速重开时
    ///    前一回合的汇总被静默丢弃。现在逐个解析并按文件名（含时间戳）升序返回。
    /// 2. Stats.csv 先于 `.perf` 落盘时不再立即兜底导出，而是等待 `csv_grace`；
    ///    宽限期内 `.perf` 到达则走正常 perf 路径，兜底仅在 perf 确实缺席时触发。
    /// 3. 已兜底导出过的 CSV，其迟到的 `.perf` 不再重复导出。
    pub fn poll_new_summary(&mut self) -> Vec<OfficialPerfSummary> {
        self.poll_new_rounds()
            .into_iter()
            .map(|(_, summary)| summary)
            .collect()
    }

    /// 轮询新落盘的 `.perf` / `Stats.csv`，按时间顺序返回 `(round_id, OfficialPerfSummary)`。
    pub fn poll_new_rounds(&mut self) -> Vec<(String, OfficialPerfSummary)> {
        self.poll_new_rounds_at(Instant::now())
    }

    /// 退出收尾时继续等待尚未超过配套文件宽限期的成绩。
    pub fn has_pending_results(&self) -> bool {
        !self.pending_perfs.is_empty() || !self.pending_csvs.is_empty()
    }

    fn poll_new_rounds_at(&mut self, now: Instant) -> Vec<(String, OfficialPerfSummary)> {
        let mut out = Vec::new();

        // ---- 1) 处理全部新 `.perf`（按文件名升序 = 时间升序）----
        let cur_perfs = Self::list_files(&self.perf_dir, ".perf");
        let mut new_perfs: Vec<PathBuf> = cur_perfs.difference(&self.known_perfs).cloned().collect();
        new_perfs.sort();

        for perf_path in &new_perfs {
            let file_name = perf_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            let stem = Self::stem_of(file_name, " Performance.perf");
            let csv_path = self.stats_dir.join(format!("{} Stats.csv", stem));

            // 该回合已经通过 CSV 兜底导出过：迟到的 perf 仅标记已知，不再二次导出
            if self.fallback_done_csvs.contains(&csv_path) {
                self.known_perfs.insert(perf_path.clone());
                self.pending_csvs.remove(&csv_path);
                self.known_csvs.insert(csv_path);
                continue;
            }

            // 仅在解析成功后才标记为已知；若游戏仍持有写句柄导致读取失败，下轮自动重试
            if let Ok(summary) = parse_perf_protobuf(perf_path) {
                self.known_perfs.insert(perf_path.clone());
                self.pending_perfs.push_back(PendingPerformance {
                    round_id: stem,
                    csv_path,
                    summary,
                    first_seen: now,
                });
            }
        }

        // ---- 1b) 为主成绩 `.perf` 等待配套 `Stats.csv`（补读暂停计数/时长），到期不阻塞后续回合 ----
        while let Some(mut pending) = self.pending_perfs.pop_front() {
            // 长预算场景（如 1000s Air Pure）配套 Stats.csv 可能稍晚落盘，给予完整 csv_grace 宽限
            let wait = if pending.summary.duration_sec > 300.0 {
                self.csv_grace
            } else {
                self.csv_grace.min(COMPANION_CSV_GRACE)
            };
            // enrich_from_stats_csv 可能部分修改字段后才报错，必须先在副本上尝试，保持原 summary 完整
            let mut enriched = pending.summary.clone();
            if enrich_from_stats_csv(&pending.csv_path, &mut enriched).is_ok() {
                pending.summary = enriched;
            } else if now.saturating_duration_since(pending.first_seen) < wait {
                self.pending_perfs.push_front(pending);
                break;
            }
            self.pending_csvs.remove(&pending.csv_path);
            if pending.csv_path.is_file() {
                self.known_csvs.insert(pending.csv_path);
            }
            out.push((pending.round_id, pending.summary));
        }

        // ---- 2) CSV 兜底（带宽限期，避免早于 `.perf` 1ms 落盘时提前排空）----
        let cur_csvs = Self::list_files(&self.stats_dir, "Stats.csv");
        for csv_path in cur_csvs.difference(&self.known_csvs) {
            self.pending_csvs.entry(csv_path.clone()).or_insert(now);
        }

        let mut ready_csvs: Vec<PathBuf> = self
            .pending_csvs
            .iter()
            .filter(|(_, first_seen)| now.saturating_duration_since(**first_seen) >= self.csv_grace)
            .map(|(p, _)| p.clone())
            .collect();
        ready_csvs.sort();

        for csv_path in ready_csvs {
            let file_name = csv_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            let stem = Self::stem_of(file_name, " Stats.csv");
            let perf_path = self.perf_dir.join(format!("{} Performance.perf", stem));

            // 配对 perf 已被处理（本轮回或此前轮次）：无需兜底
            if self.known_perfs.contains(&perf_path) {
                self.pending_csvs.remove(&csv_path);
                self.known_csvs.insert(csv_path);
                continue;
            }

            let mut summary = OfficialPerfSummary {
                // 仅有 CSV、无 perf 文件时如实标记为未匹配 perf
                perf_file_matched: false,
                duration_sec: 60.0,
                ..Default::default()
            };
            if enrich_from_stats_csv(&csv_path, &mut summary).is_ok() {
                // CSV 本身不含 UTC 时间戳：用文件落盘时刻（≈回合结束）减去局时
                // 近似回合开始时间，保证 timestamp_utc 仍为 ISO-8601 UTC 契约格式。
                let end_ms = fs::metadata(&csv_path)
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or_else(|| {
                        SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_millis() as u64)
                            .unwrap_or(0)
                    });
                summary.wall_end_epoch_ms = i64::try_from(end_ms).ok();
                let wall_sec = summary.duration_sec + summary.pauses.map_or(0.0, |(_, sec)| sec);
                let start_ms = end_ms.saturating_sub((wall_sec * 1000.0).round() as u64);
                summary.timestamp_utc = format_epoch_ms_iso8601(start_ms);
                self.known_csvs.insert(csv_path.clone());
                self.pending_csvs.remove(&csv_path);
                self.fallback_done_csvs.insert(csv_path);
                out.push((stem, summary));
            }
        }

        out
    }
}

impl Default for PerfWatcher {
    fn default() -> Self {
        Self::new()
    }
}

/// 将 Unix 毫秒时间戳格式化为标准 ISO-8601 UTC 字符串（`YYYY-MM-DDTHH:MM:SSZ`）。
///
/// 防御性约定：若传入数值小于 `1e11`（秒级时间戳到公元 5138 年仍小于该值，
/// 而本项目 2026 年的毫秒值约 `1.79e12`），按“秒”解释并乘以 1000，
/// 兼容误传秒级时间戳的上游；1973 年以前的毫秒值不在本项目数据范围内。
/// 日期换算采用 Howard Hinnant civil_from_days 算法（与 main.rs 的日期文件夹
/// 算法同源），不引入 chrono 等外部依赖，遵守 Cargo.lock 锁版本约束。
pub fn format_epoch_ms_iso8601(epoch_ms: u64) -> String {
    let ms = if epoch_ms < 100_000_000_000 {
        epoch_ms.saturating_mul(1000)
    } else {
        epoch_ms
    };
    let secs = ms / 1000;
    let days = secs / 86400;
    let rem = secs % 86400;
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);

    let z = days as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, m, d, hour, minute, second
    )
}

/// 帧窗内的遥测开火增量：末帧累计开火数减首帧累计开火数（饱和减法）。
/// 对从 0 开始的完整回合即为总开火数；对中途截断的帧窗则为窗内增量。
pub fn span_shots(frames: &[WorldFrameSnapshot]) -> u32 {
    let mut valid = frames.iter().filter(|f| f.weapon_counter_valid);
    let Some(first) = valid.next() else { return 0 };
    valid.next_back().map_or(0, |last| {
        last.shots_fired_total
            .saturating_sub(first.shots_fired_total)
    })
}

/// stash 是否可直接用于本局对账：非空、年龄未超限、开火增量与官方偏差 ≤ ±1。
/// 满足时主循环无需排空环形缓冲，直接消费 stash（保留 ring 给下一回合）。
pub fn stash_matches_perf(stash: &[WorldFrameSnapshot], age_ms: f64, official_fired: u32) -> bool {
    !stash.is_empty()
        && age_ms <= STASH_DIRECT_MAX_AGE_MS
        && span_shots(stash).abs_diff(official_fired) <= SHOT_TOLERANCE
}

/// 对账帧窗选择结果（纯函数输出，便于单元/集成回放测试）。
pub struct ReconcilePick {
    /// 最终用于导出的帧序列（可能来自 stash、ring 或二者合并）。
    pub frames: Vec<WorldFrameSnapshot>,
    /// 未被选用、需要按原顺序推回环形缓冲的帧（仅 stash 胜出时非空）。
    pub ring_leftover: Vec<WorldFrameSnapshot>,
    /// 决策原因（中文），供守护进程写入对账诊断日志。
    pub reason: &'static str,
    /// 是否实际采用了传入的 stash（任务包 H 追加）。
    /// 为 `false` 时调用方应把 `unused_stash` 回填队列，供后续到达的 `.perf` 配对，
    /// 避免「本回合帧窗被误判为孤儿而丢弃」导致的后续全链错位。
    pub used_stash: bool,
    /// 未被采用、可原样回填队列的 stash 帧窗（仅 `used_stash == false` 且确实传入 stash 时非空）。
    pub unused_stash: Option<Vec<WorldFrameSnapshot>>,
}

/// 结合开局盲窗基线评估帧窗的等效开火数：
/// 若帧窗计数器单调不减且首帧开火 > 0、末帧绝对值与官方偏差 <= ±1（典型如开局盲窗基线补偿场景），
/// 视作与官方等价，避免被旧废局 stash 抢占。
fn effective_round_fired(frames: &[WorldFrameSnapshot], official_fired: u32) -> u32 {
    let span = span_shots(frames);
    if frames.len() >= 2
        && frames[0].shots_fired_total > 0
        && frames
            .windows(2)
            .all(|w| w[1].shots_fired_total >= w[0].shots_fired_total)
    {
        let last_fired = frames[frames.len() - 1].shots_fired_total;
        if last_fired.abs_diff(official_fired) <= SHOT_TOLERANCE {
            return last_fired;
        }
    }
    span
}

/// 在 stash 未直接匹配时，综合 stash 与已排空的 ring 选择最优帧窗。
///
/// 决策顺序：
/// 1. 若 stash 与 ring 时间连续（ring 首帧晚于 stash 末帧、空洞 ≤ 30s）且
///    计数器单调衔接（ring 首帧开火数 ≥ stash 末帧），合并后增量与官方偏差 ≤ ±1
///    → 合并导出。修复“同一回合被假重置/断流拆成两段”导致的截断（瓶颈 1）。
/// 2. ring 增量与官方偏差 ≤ ±1 → 用 ring（stash 视为孤儿丢弃）。
/// 3. stash 增量更接近官方（或 ring 为空）→ 用 stash，ring 推回缓冲。
/// 4. 否则用更接近官方的 ring（stash 丢弃）。
///
/// 传入的 stash 已被主循环从队列弹出：无论是否选用都不再回填队列，
/// 超过 120s 的过期 stash 直接按 None 处理，避免污染后续回合。
pub fn pick_frames_for_perf(
    stash: Option<(f64, Vec<WorldFrameSnapshot>)>,
    ring: Vec<WorldFrameSnapshot>,
    official_fired: u32,
) -> ReconcilePick {
    let stash = stash.filter(|(age_ms, _)| *age_ms <= STASH_EXPIRE_MS);
    let ring_eff = effective_round_fired(&ring, official_fired);

    if let Some((_age_ms, st)) = stash {
        let st_eff = effective_round_fired(&st, official_fired);

        // 1) 尝试连续合并（兼容 ring 开头因武器瞬时读失败产生的短暂 0 值前缀）
        if !st.is_empty() && !ring.is_empty() {
            let a = &st[st.len() - 1];
            let merge_start_idx = if ring[0].shots_fired_total >= a.shots_fired_total {
                Some(0usize)
            } else {
                ring.iter()
                    .position(|f| f.shots_fired_total >= a.shots_fired_total)
                    .filter(|&idx| ring[..idx].iter().all(|z| z.shots_fired_total == 0))
            };
            if let Some(start_idx) = merge_start_idx {
                let b = &ring[start_idx];
                let gap_ms = b.timestamp_ms - a.timestamp_ms;
                if gap_ms > 0.0 && gap_ms <= MERGE_MAX_GAP_MS {
                    let merged_span = ring[ring.len() - 1]
                        .shots_fired_total
                        .saturating_sub(st[0].shots_fired_total);
                    if merged_span.abs_diff(official_fired) <= SHOT_TOLERANCE {
                        let mut frames = st;
                        frames.extend(ring.into_iter().skip(start_idx));
                        return ReconcilePick {
                            frames,
                            ring_leftover: Vec::new(),
                            reason: "stash+ring 连续合并后与官方开火数匹配",
                            used_stash: true,
                            unused_stash: None,
                        };
                    }
                }
            }
        }

        // 2) ring 精确匹配官方
        if !ring.is_empty() && ring_eff.abs_diff(official_fired) <= SHOT_TOLERANCE {
            return ReconcilePick {
                frames: ring,
                ring_leftover: Vec::new(),
                reason: "ring 与官方开火数匹配（stash 回填队列）",
                used_stash: false,
                unused_stash: Some(st),
            };
        }

        // 3) stash 更接近官方（或 ring 为空）
        let st_diff = st_eff.abs_diff(official_fired);
        let rg_diff = ring_eff.abs_diff(official_fired);
        if ring.is_empty() || st_diff <= rg_diff {
            return ReconcilePick {
                frames: st,
                ring_leftover: ring,
                reason: "stash 更接近官方开火数（ring 推回缓冲）",
                used_stash: true,
                unused_stash: None,
            };
        }

        // 4) ring 更接近官方
        return ReconcilePick {
            frames: ring,
            ring_leftover: Vec::new(),
            reason: "ring 更接近官方开火数（stash 回填队列）",
            used_stash: false,
            unused_stash: Some(st),
        };
    }

    ReconcilePick {
        frames: ring,
        ring_leftover: Vec::new(),
        reason: "无 stash，直接使用 ring",
        used_stash: false,
        unused_stash: None,
    }
}

/// 以仅允许共享读（`FILE_SHARE_READ`）模式打开已写完的成绩文件；若游戏仍持有写句柄则返回错误以便重试。
fn open_finished_score(path: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    options.open(path)
}

/// `.perf` 逐秒分段统计桶（仅用于历史局内曲线按需展示，不写入 `OfficialPerfSummary` 冻结字段）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PerfSecondBucket {
    pub sec: u32,
    pub shots_fired: u32,
    pub shots_hit: u32,
    pub shots_missed: u32,
    pub kills: u32,
    pub score_delta: f32,
    pub accuracy_pct: Option<f32>,
}

/// Only real budget/clock metadata qualifies; legacy defaults remain display-only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum MinuteClock {
    #[default]
    Unknown,
    Declared,
    ReachedLastTick,
}

/// Coverage of observation windows. Reconciled snapshots may straddle a missing
/// tick; their sum is known only between observed endpoints, not inside them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum TickCoverage {
    #[default]
    Independent,
    Unverified,
    Reconciled,
}

impl TickCoverage {
    pub(crate) fn covers(self, ticks: &[bool], a: usize, b: usize, contiguous: impl FnOnce() -> bool) -> bool {
        if self != Self::Independent {
            if a >= b || b > ticks.len() || (a > 0 && !ticks[a - 1]) {
                return false;
            }
            if self == Self::Reconciled {
                return ticks[b - 1];
            }
        }
        contiguous()
    }
}

/// `.perf` 完整解码结果（汇总 + 逐秒事件时间轴）。
#[derive(Debug, Clone, Default)]
pub struct PerfDecodedRun {
    pub(crate) chart_clock: PerfChartEvidence,
    pub summary: OfficialPerfSummary,
    pub timeline: Vec<PerfSecondBucket>,
    /// A real 60-second normal-speed budget, never the legacy duration fallback.
    pub(crate) minute_clock: MinuteClock,
    // Only a declared fixed budget, a known fixed mode, and individually timestamped
    // nonzero score events qualify for comparing official score increments.
    pub(crate) score_budget: Option<usize>,
    pub(crate) complete_score_ticks: bool,
    /// Includes witnessed silent seconds (movement/reload/etc.), not just score-series events.
    pub(crate) score_last_tick: f32,
    pub(crate) recorded_score: bool,
    pub(crate) score_coverage: Vec<bool>,
    /// Observed near-end-of-second snapshots; not an assertion that absent buckets scored zero.
    pub(crate) tick_coverage: TickCoverage,
    pub time_scale: f32,
    pub has_timed_events: bool,
    /// 实际逐秒事件到达的最大墙钟秒数（0.0 表示无带时间戳事件）。
    pub observed_last_wall_sec: f64,
}

/// Native wire-format Protobuf parser for KovaaK's `*.perf` (`performance.proto` v1).
pub fn parse_perf_protobuf(path: &Path) -> Result<OfficialPerfSummary, String> {
    parse_perf_protobuf_inner(path, false).map(|r| r.summary)
}

/// 解析 `.perf` 文件并返回汇总与逐秒事件曲线（按需调用，不修改实时 `PerfWatcher` 状态）。
pub fn parse_perf_protobuf_with_timeline(path: &Path) -> Result<PerfDecodedRun, String> {
    parse_perf_protobuf_inner(path, true)
}

pub(crate) fn parse_perf_protobuf_inner(
    path: &Path,
    collect_timeline: bool,
) -> Result<PerfDecodedRun, String> {
    use std::io::Read;
    let mut blob = Vec::new();
    open_finished_score(path)
        .and_then(|mut f| f.read_to_end(&mut blob))
        .map_err(|e| e.to_string())?;
    let mut decoded = parse_perf_proto_detailed(&blob, collect_timeline)?;
    decoded.summary.wall_end_epoch_ms = fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok());
    if decoded.summary.timestamp_utc.is_empty() {
        // 缺少开局时间时由文件落盘时刻估算，墙钟结束锚点单独保留。
        if let Some(end) = decoded
            .summary
            .wall_end_epoch_ms
            .and_then(|ms| u64::try_from(ms).ok())
        {
            let duration = if decoded.summary.duration_sec <= 300.0 {
                decoded.summary.duration_sec
            } else {
                0.0
            };
            decoded.summary.timestamp_utc =
                format_epoch_ms_iso8601(end.saturating_sub((duration * 1000.0) as u64));
        }
    }
    Ok(decoded)
}

/// 只读解析独立 `Stats.csv`（用于官方历史补全，不触发实时配对）。
pub fn parse_stats_csv_standalone(path: &Path) -> Result<OfficialPerfSummary, String> {
    let mut summary = OfficialPerfSummary {
        perf_file_matched: false,
        duration_sec: 60.0,
        ..Default::default()
    };
    enrich_from_stats_csv(path, &mut summary)?;
    summary.wall_end_epoch_ms = fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok());
    if summary.timestamp_utc.is_empty() {
        if let Some(end) = summary
            .wall_end_epoch_ms
            .and_then(|ms| u64::try_from(ms).ok())
        {
            let pause_sec = summary.pauses.map_or(0.0, |(_, d)| d);
            let raw_span_sec = summary.duration_sec + pause_sec;
            let span_sec = if raw_span_sec.is_finite() {
                raw_span_sec.max(0.0)
            } else {
                0.0
            };
            summary.timestamp_utc =
                format_epoch_ms_iso8601(end.saturating_sub((span_sec * 1000.0).round() as u64));
        }
    }
    Ok(summary)
}

#[cfg(test)]
fn parse_perf_proto(blob: &[u8]) -> Result<OfficialPerfSummary, String> {
    parse_perf_proto_detailed(blob, false).map(|r| r.summary)
}

fn parse_perf_proto_detailed(blob: &[u8], collect_timeline: bool) -> Result<PerfDecodedRun, String> {
    let top_fields = parse_pb_fields(blob)?;

    let mut summary = OfficialPerfSummary {
        pauses: None,
        perf_file_matched: true,
        duration_sec: 60.0,
        ..Default::default()
    };
    let mut score_budget = None;
    let mut scored = false;
    let mut score_clock_valid = true;
    let mut raw_ticks=Vec::new();
    let mut standard_minute = false;
    let mut alternate_mode = false;
    let mut last_tick = 0.0f32;
    let mut effective_time_scale = 1.0f32;
    let mut declared_game_sec = None;
    // Separate chart evidence from legacy summary fallbacks. These are read
    // only in a requested offline timeline decode.
    let mut explicit_fixed_mode = None;
    let mut explicit_clock = None;
    let mut chart_profile_seen = false;
    let mut native_stamp = None;
    let mut stamp_seen = false;
    let mut chart_pause = false;
    let mut raw_timed_events: Vec<(f32, u32, u32, u32, u32, f32)> = Vec::new();
    let mut has_timed_events = false;

    for (fn_num, wire_type, val) in top_fields {
        if fn_num == 1 && wire_type == 2 {
            let PbValue::Bytes(header) = val else {
                unreachable!()
            };
            for (number, wire, value) in parse_pb_fields(header)? {
                match (number, wire, value) {
                    (4, 0, PbValue::Varint(v)) => {
                        alternate_mode |= v != 1;
                        explicit_fixed_mode = Some(explicit_fixed_mode.is_none() && v == 1);
                    }
                    (1, 2, PbValue::Bytes(b)) => {
                        summary.scenario_name = String::from_utf8_lossy(b).into_owned()
                    }
                    (2, 2, PbValue::Bytes(b)) => {
                        summary.scenario_hash = String::from_utf8_lossy(b).into_owned()
                    }
                    (3, 0, PbValue::Varint(ts)) => {
                        native_stamp = (!stamp_seen && ts > 0).then_some(ts);
                        stamp_seen = true;
                        summary.timestamp_utc = format_epoch_ms_iso8601(ts)
                    }
                    (5, 2, PbValue::Bytes(params)) => {
                        let mut chart_profile_unique = !chart_profile_seen;
                        chart_profile_seen = true;
                        let mut raw_duration: Option<f32> = None;
                        let mut time_scale: Option<f32> = None;
                        for field in parse_pb_fields(params)? {
                            match field {
                                (1, 5, PbValue::Fixed32(duration)) => {
                                    chart_profile_unique &= raw_duration.is_none();
                                    raw_duration = Some(duration);
                                }
                                // PerformanceFile v1 / ChallengeProfileSnapshot:
                                // max lives, end-after-kills and end-after-damage can finish early.
                                (4, 0, PbValue::Varint(n)) => alternate_mode |= n != 0,
                                (11 | 12, 5, PbValue::Fixed32(n)) => alternate_mode |= n != 0.0,
                                (10, 5, PbValue::Fixed32(ts)) => {
                                    chart_profile_unique &= time_scale.is_none();
                                    time_scale = Some(ts);
                                }
                                _ => {}
                            }
                        }
                        // 变速场景（如 75% SlowMo）下 `.perf` 的 `f5.f1` 存的是时间缩放后的游戏内预算
                        // （如 60s * 0.75 = 45.0s），需除以全局 `time_scale`（`f5.f10`）还原真实墙钟时长，
                        // 否则裁剪器会把完整 60s 帧流截成 45s 引发对账缺帧；仅接受 `0.25..=4.0` 合理区间，
                        // 越界或非有限值回退 `1.0` 以防异常 `.perf` 扭曲权威时长。
                        let scale = time_scale
                            .filter(|v| v.is_finite() && (0.25..=4.0).contains(v))
                            .unwrap_or(1.0);
                        effective_time_scale = scale;
                        explicit_clock = None;
                        if let (true,Some(game_sec),Some(explicit_scale))=(chart_profile_unique,raw_duration,time_scale){
                            if game_sec.is_finite() && game_sec>0.0 && game_sec!=1000.0 && explicit_scale==scale{
                                explicit_clock=Some(f64::from(game_sec)/f64::from(scale));
                            }
                        }
                        score_budget = raw_duration.and_then(|d| {
                            let seconds = f64::from(d) / f64::from(scale);
                            ((3.0..=3600.0).contains(&seconds.round()) &&
                                (seconds - seconds.round()).abs() <= 0.001 &&
                                time_scale == Some(scale) && d != 1000.0).then_some(seconds.round() as usize)
                        });
                        standard_minute =
                            raw_duration == Some(60.0) && time_scale.unwrap_or(1.0) == 1.0;
                        if let Some(dur) = raw_duration.filter(|v| v.is_finite() && *v > 0.0) {
                            declared_game_sec = Some(dur);
                            let wall_sec = f64::from(dur) / f64::from(scale);
                            if wall_sec.is_finite() && wall_sec > 0.0 {
                                summary.duration_sec = wall_sec;
                            }
                        }
                    }
                    _ => {}
                }
            }
        } else if fn_num == 2 {
            let PbValue::Bytes(event) = val else {
                return Err("事件消息类型错误".into());
            };
            let mut rel_sec: Option<f32> = None;
            let mut ev_fired = 0u32;
            let mut ev_hit = 0u32;
            let mut ev_missed = 0u32;
            let mut ev_kills = 0u32;
            let mut ev_score = 0.0f32;
            let mut score_event = false;
            let mut nonzero_score_event = false;
            for (kind, wire, payload) in parse_pb_fields(event)? {
                if kind == 1 && wire == 5 {
                    if let PbValue::Fixed32(sec) = payload {
                        if sec.is_finite() && sec >= 0.0 {
                            last_tick = last_tick.max(sec);
                            rel_sec = Some(sec);
                            has_timed_events = true;
                        }
                    }
                    continue;
                }
                // Normal-speed comparisons exclude pauses, adaptive target changes and random sensitivity.
                alternate_mode |= matches!(kind, 13 | 16 | 17 | 18);
                chart_pause |= kind==13;
                if !matches!(kind, 2 | 3 | 7 | 8) && !(collect_timeline && kind == 4) {
                    continue;
                }
                let PbValue::Bytes(inner) = payload else {
                    return Err("事件载荷类型错误".into());
                };
                let fields = parse_pb_fields(inner)?;
                // 空子消息是省略默认零值的合法编码。扩展字段不能冒充数值字段。
                let value = fields.into_iter().rev().find(|(number, _, _)| *number == 1);
                if kind == 7 {
                    let score = match value {
                        Some((1, 5, PbValue::Fixed32(v))) => v,
                        Some((1, 0, PbValue::Varint(v))) => v as f32,
                        None if inner.is_empty() => 0.0,
                        _ => return Err("分数事件的数值字段非法".into()),
                    };
                    summary.official_score += score;
                    if !summary.official_score.is_finite() {
                        return Err("成绩分数非有限".into());
                    }
                    score_event = true;
                    nonzero_score_event |= score != 0.0;
                    ev_score += score;
                } else {
                    let count = match value {
                        Some((1, 0, PbValue::Varint(v))) => {
                            u32::try_from(v).map_err(|_| "事件计数越界")?
                        }
                        None if inner.is_empty() => 0,
                        _ => return Err("计数事件的数值字段非法".into()),
                    };
                    if kind == 4 {
                        // `shotsMissed` 仅用于逐秒曲线统计，不覆盖既有的 shots_fired / shots_hit 口径。
                        ev_missed = ev_missed.saturating_add(count);
                        continue;
                    }
                    let total = match kind {
                        2 => {
                            ev_fired = ev_fired.saturating_add(count);
                            &mut summary.official_shots_fired
                        }
                        3 => {
                            ev_hit = ev_hit.saturating_add(count);
                            &mut summary.official_shots_hit
                        }
                        _ => {
                            summary.official_kills_verified = true;
                            ev_kills = ev_kills.saturating_add(count);
                            &mut summary.official_kills
                        }
                    };
                    *total = total.checked_add(count).ok_or("累计事件计数越界")?;
                }
            }
            if collect_timeline {
                if score_event {
                    scored |= rel_sec.is_some();
                    score_clock_valid &= !nonzero_score_event || rel_sec.is_some();
                }
                if let Some(sec) = rel_sec {
                    raw_ticks.push(sec);
                    if ev_fired > 0 || ev_hit > 0 || ev_missed > 0 || ev_kills > 0 || ev_score != 0.0
                    {
                        raw_timed_events
                            .push((sec, ev_fired, ev_hit, ev_missed, ev_kills, ev_score));
                    }
                }
            }
        }
    }

    if summary.scenario_name.is_empty() {
        return Err("Incomplete performance header".into());
    }

    summary.pause_detected = chart_pause;
    let mut observed_last_wall_sec = 0.0f64;
    let mut score_coverage=Vec::new();
    let mut complete_score_ticks=false;
    let mut sparse_end_ticks = false;
    let mut normalized_last_tick=0.;
    let chart_clock=if collect_timeline {
        let declared=explicit_clock.filter(|_| explicit_fixed_mode==Some(true) && !alternate_mode);
        PerfChartEvidence::decode(&raw_ticks,&raw_timed_events,declared,score_clock_valid && scored,native_stamp,chart_pause)
    } else { PerfChartEvidence::native_only(native_stamp) };
    let timeline = if collect_timeline && has_timed_events && !raw_timed_events.is_empty() {
        // Modern exports report wall-clock events even when the header budget is scaled.
        // For older game-clock exports require *both* a scaled first tick and a last
        // tick near the scaled budget. A short/quiet recording alone is not evidence.
        let mut first = f32::INFINITY;
        let mut last = 0.0_f32;
        let mut near_tick_ends = true;
        let mut first_ticks = 0u8;
        let mut before_boundary = false;
        let mut contiguous_ticks = 0u32;
        for &(sec, ..) in &raw_timed_events {
            first = first.min(sec);
            last = last.max(sec);
            let tick = sec.round();
            near_tick_ends &= tick >= 1.0 && (sec - tick).abs() <= 0.02;
            if tick == (contiguous_ticks + 1) as f32 {
                contiguous_ticks += 1;
            }
            if (1.0..=3.0).contains(&tick) {
                first_ticks |= 1 << (tick as u32 - 1);
                before_boundary |= sec < tick;
            }
        }
        // Snap only an observed 1 Hz end-of-second grid; arbitrary shot times retain
        // normal [start, end) semantics. Missing ticks still produce missing buckets.
        let scale = effective_time_scale;
        // Exact or consistently late ticks have no negative jitter to disambiguate a
        // boundary. Accept only a witnessed whole grid 1..N ending at the wall budget.
        let complete_grid = declared_game_sec.is_some_and(|budget| {
            let end = budget / scale;
            (3.0..=3600.0).contains(&end.round())
                && (end - contiguous_ticks as f32).abs() <= 0.02
                && last.round() == contiguous_ticks as f32
        });
        let tick_ends = near_tick_ends && first_ticks == 7 && (before_boundary || complete_grid);
        let game_clock = !tick_ends && (scale - 1.0).abs() > 0.02
            && (first - scale).abs() < 0.02 && (first - 1.0).abs() > 0.02
            && declared_game_sec.is_some_and(|budget| {
                last <= budget + 0.02 && last >= budget - scale - 0.02
                    && (last - budget / scale).abs() > 1.0
            });
        let wall_time = |sec: f32| if game_clock { sec / scale } else { sec };
        let bucket_index = |sec: f32| {
            let sec = wall_time(sec);
            (if tick_ends { sec.round() - 1.0 } else { sec.floor() }).clamp(0.0, 3599.0) as usize
        };
        if let Some(d) = score_budget.filter(|_| score_clock_valid && !alternate_mode) {
            score_coverage.resize(d,false);
            let mut last_wall=0.0_f32;
            // The sparse v1 exporter can combine one missing tick into the next.
            // Only trust an observed end-of-second grid, not arbitrary shot timestamps
            // or ambiguous older scaled clocks. The official raw timeline stays intact.
            let grid = !game_clock && raw_ticks.windows(2).all(|w| w[0] <= w[1])
                && raw_ticks.iter().all(|&tick| {
                    let end = bucket_index(tick) as f32 + 1.0;
                    (tick - end).abs() <= 0.10 && (tick < end || tick_ends)
                });
            for tick in raw_ticks {
                let t=wall_time(tick);
                last_wall=last_wall.max(t);
                if let Some(covered)=score_coverage.get_mut(bucket_index(tick)){*covered=true;}
            }
            sparse_end_ticks = grid && score_coverage.iter().filter(|&&v| v).take(3).count() == 3
                && score_coverage.contains(&false);
            normalized_last_tick=last_wall;
            complete_score_ticks=score_coverage.iter().all(|b|*b) && (last_wall-d as f32).abs()<=0.1;
        }
        observed_last_wall_sec = f64::from(wall_time(last));
        let bucket_count = bucket_index(last) + 1;
        let mut buckets: Vec<PerfSecondBucket> = (0..bucket_count)
            .map(|sec| PerfSecondBucket {
                sec: sec as u32,
                ..Default::default()
            })
            .collect();
        for (raw_sec, fired, hit, missed, kills, score) in raw_timed_events {
            let b = &mut buckets[bucket_index(raw_sec)];
            b.shots_fired = b.shots_fired.saturating_add(fired);
            b.shots_hit = b.shots_hit.saturating_add(hit);
            b.shots_missed = b.shots_missed.saturating_add(missed);
            b.kills = b.kills.saturating_add(kills);
            b.score_delta += score;
        }
        for b in &mut buckets {
            b.accuracy_pct = (b.shots_fired > 0)
                .then_some((b.shots_hit as f32 / b.shots_fired as f32) * 100.0);
        }
        buckets
    } else {
        Vec::new()
    };

    Ok(PerfDecodedRun {
        chart_clock, timeline,
        score_budget: score_budget.filter(|&d| !alternate_mode && score_clock_valid && (scored ||
            (summary.official_shots_fired > 0 && summary.official_shots_hit == 0 && summary.official_kills == 0 && summary.official_score == 0.)) &&
            normalized_last_tick <= d as f32 + 0.10),
        complete_score_ticks, score_coverage, recorded_score:scored, summary,
        tick_coverage: if sparse_end_ticks { TickCoverage::Unverified } else { TickCoverage::Independent },
        score_last_tick: normalized_last_tick,
        minute_clock: if !standard_minute || alternate_mode || last_tick > 60.1 {
            MinuteClock::Unknown
        } else if last_tick >= 59.9 {
            MinuteClock::ReachedLastTick
        } else {
            MinuteClock::Declared
        },
        time_scale: effective_time_scale,
        has_timed_events,
        observed_last_wall_sec,
    })
}

/// 把 `Stats.csv` 的 `HH:MM:SS.mmm` 时间转成当日秒数。
///
/// Stats.csv 的时间没有日期，只用于同一行表内的首杀/末杀差值，因此使用「当日秒数」
/// 即可；跨午夜时由调用方补 86400 秒。
fn parse_hms_to_sec_of_day(raw: &str) -> Option<f64> {
    let mut parts = raw.trim().split(':');
    let h: f64 = parts.next()?.trim().parse().ok()?;
    let m: f64 = parts.next()?.trim().parse().ok()?;
    let s: f64 = parts.next()?.trim().parse().ok()?;
    if parts.next().is_some() || !h.is_finite() || !m.is_finite() || !s.is_finite() {
        return None;
    }
    (h.fract() == 0.0
        && m.fract() == 0.0
        && (0.0..24.0).contains(&h)
        && (0.0..60.0).contains(&m)
        && (0.0..60.0).contains(&s))
    .then_some(h * 3600.0 + m * 60.0 + s)
}

/// Fight Time 在不同游戏版本里可能是 `HH:MM:SS.mmm`，也可能直接是秒数
/// （实机 Air Pure Stats.csv 为 `69.773003`）。
fn parse_duration_seconds(raw: &str) -> Option<f64> {
    parse_hms_to_sec_of_day(raw).or_else(|| {
        let v: f64 = raw.trim().parse().ok()?;
        (v.is_finite() && (0.0..86_400.0).contains(&v)).then_some(v)
    })
}

pub fn is_usable_csv_duration(sec: f64) -> bool {
    sec.is_finite() && sec > 0.5
}

fn csv_count(raw: &str) -> Option<u32> {
    let v: f64 = raw.trim().parse().ok()?;
    (v.is_finite() && (0.0..=f64::from(u32::MAX)).contains(&v) && v.fract() == 0.0)
        .then_some(v as u32)
}

/// 保留带引号的武器名或场景名中的逗号与双引号。
fn csv_columns(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => cells.push(std::mem::take(&mut field)),
            _ => field.push(ch),
        }
    }
    cells.push(field);
    cells
}

#[derive(Clone, Copy)]
struct WeaponColumns {
    name: usize,
    shots: Option<usize>,
    hits: Option<usize>,
    misses: Option<usize>,
}

impl WeaponColumns {
    fn counts(self, row: &[String]) -> Option<(u32, u32)> {
        if row.get(self.name)?.trim().is_empty() {
            return None;
        }
        let read = |i: usize| csv_count(row.get(i)?.trim());
        // 任意两列可推出第三列；存在的列须全部有效且能对账。
        let shots = self.shots.map(read);
        let hits = self.hits.map(read);
        let misses = self.misses.map(read);
        match (shots, hits, misses) {
            (Some(Some(s)), Some(Some(h)), None) if h <= s => Some((s, h)),
            (Some(Some(s)), None, Some(Some(m))) => Some((s, s.checked_sub(m)?)),
            (None, Some(Some(h)), Some(Some(m))) => Some((h.checked_add(m)?, h)),
            (Some(Some(s)), Some(Some(h)), Some(Some(m))) if h.checked_add(m) == Some(s) => {
                Some((s, h))
            }
            _ => None,
        }
    }
}

/// 解析 `Stats.csv` 并回填官方计数、暂停记录与实测时长。
pub fn enrich_from_stats_csv(path: &Path, summary: &mut OfficialPerfSummary) -> Result<(), String> {
    enrich_for_history(path, summary, MinuteClock::Unknown).map(|_| ())
}

/// Normal scoring remains tolerant of partial rows. A sector record may only use the
/// stricter, independently reconciled clock returned here; nothing new is serialized.
pub(crate) fn enrich_for_history(
    path: &Path,
    summary: &mut OfficialPerfSummary,
    minute: MinuteClock,
) -> Result<u8, String> {
    read_history_csv(path, summary, minute).map(|proof| proof.kill_sectors)
}

#[derive(Default)]
pub(crate) struct HistoryCsvProof {
    pub(crate) pb_rules: Option<[u8;32]>,
    pub(crate) chart_hash_matches: bool,
    pub(crate) chart_no_pause: bool,
    pub(crate) chart_score_matches: bool,
    pub(crate) chart_fired_conflict: bool,
    pub(crate) chart_hits_conflict: bool,
    pub(crate) kill_sectors: u8,
    pub(crate) has_score_clock: bool,
    pub(crate) end_seconds: Option<f64>,
    pub(crate) time_remaining: Option<f64>,
    pub(crate) file_elapsed: Option<f64>,
    /// Independent CSV shot/hit totals agree with the original .perf and explicitly report no pauses.
    pub(crate) reconciled_counts_no_pause: bool,
}

pub(crate) fn read_history_csv(
    path: &Path, summary: &mut OfficialPerfSummary, minute: MinuteClock,
) -> Result<HistoryCsvProof, String> {
    use std::io::Read;
    // 保留 open_finished_score 的 FILE_SHARE_READ 共享锁语义，避免读取游戏尚未写完的半成品 CSV；
    // 先读原始字节再做容错解码，防止本地化场景名中的非 UTF-8 字节触发 InvalidData 导致整局统计被拒收。
    let mut raw_bytes = Vec::new();
    open_finished_score(path)
        .and_then(|mut f| f.read_to_end(&mut raw_bytes))
        .map_err(|e| e.to_string())?;
    let decoded = String::from_utf8_lossy(&raw_bytes);
    let text = decoded.strip_prefix('\u{FEFF}').unwrap_or(&decoded);
    let original_perf_score=summary.official_score;
    let mut pause_count = None;
    let mut pause_duration = None;
    let mut pb_settings = pb_rules::Builder::default();
    let mut score_seen = false;
    let mut time_remaining=None;
    let mut unique_clock_fields = std::collections::HashSet::new();
    let mut score_clock_valid = true;
    let mut count_rows_unique = true;
    let mut hit_count = None;
    let mut miss_count = None;
    let mut weapon_columns: Option<WeaponColumns> = None;
    let mut weapon_totals = Some((0u32, 0u32));
    let mut weapon_rows = 0usize;
    let mut kill_columns: Option<(usize, usize)> = None;
    let perf_kills = summary
        .official_kills_verified
        .then_some(summary.official_kills);
    let mut sector_input_valid = true;
    let mut kill_times = std::collections::BTreeMap::new();
    let mut csv_kills = None;
    let mut challenge_start_sec: Option<f64> = None;
    let mut challenge_end_sec: Option<f64> = None;
    let mut fight_time_sec: Option<f64> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            weapon_columns = None;
            kill_columns = None;
            continue;
        }
        let cells = csv_columns(line);
        let col = |name: &str| {
            cells
                .iter()
                .position(|c| c.trim().eq_ignore_ascii_case(name))
        };
        if let (Some(id), Some(time)) = (col("Kill #"), col("Timestamp")) {
            kill_columns = Some((id, time));
            weapon_columns = None;
            continue;
        }
        if let Some(name) =
            col("Weapon").filter(|_| col("Shots").or(col("Hits")).or(col("Hit Count")).is_some())
        {
            weapon_columns = Some(WeaponColumns {
                name,
                shots: col("Shots"),
                hits: col("Hits").or(col("Hit Count")),
                misses: col("Misses").or(col("Miss Count")),
            });
            kill_columns = None;
            continue;
        }
        let key = cells[0].trim().trim_end_matches(':');
        if cells[0].trim().ends_with(':') {
            pb_settings.observe(key, cells.get(1).map(String::as_str).unwrap_or(""));
        }
        let summary_row = matches!(
            key,
            "Scenario"
                | "Time Remaining" | "Hash"
                | "Pause Count"
                | "Pause Duration"
                | "Score"
                | "Kills"
                | "Hit Count"
                | "Miss Count"
                | "Challenge Start"
                | "Challenge End"
                | "Fight Time"
        );
        if matches!(key, "Score" | "Scenario" | "Time Remaining" | "Hash" | "Pause Count" | "Pause Duration" | "Challenge Start" | "Challenge End" | "Fight Time") {
            score_clock_valid &= unique_clock_fields.insert(key.to_owned());
            if key == "Hash" && summary.perf_file_matched {
                score_clock_valid &= cells.get(1).is_some_and(|v|v.trim()==summary.scenario_hash);
            }
            if key == "Scenario" && !summary.scenario_name.is_empty() {
                score_clock_valid &= cells.get(1).is_some_and(|v| v.trim().eq_ignore_ascii_case(&summary.scenario_name));
            }
        }
        if summary_row {
            sector_input_valid &= cells.get(1).is_some_and(|value| !value.trim().is_empty());
            kill_columns = None;
            weapon_columns = None;
        } else if let Some((id, time)) = kill_columns {
            if let (Some(n), Some(t)) = (
                cells.get(id).and_then(|s| csv_count(s)).filter(|&n| n > 0),
                cells.get(time).and_then(|s| parse_hms_to_sec_of_day(s)),
            ) {
                sector_input_valid &= !kill_times.contains_key(&n);
                kill_times.entry(n).or_insert(t);
            } else {
                sector_input_valid = false;
            }
            continue;
        } else if let Some(header) = weapon_columns {
            weapon_rows += 1;
            weapon_totals = weapon_totals.and_then(|(f, h)| {
                let (fired, hit) = header.counts(&cells)?;
                Some((f.checked_add(fired)?, h.checked_add(hit)?))
            });
            continue;
        }
        if let Some(value) = cells.get(1) {
            let val = value.trim();
            match key {
                "Scenario" if summary.scenario_name.is_empty() => {
                    summary.scenario_name = val.to_string();
                }
                "Time Remaining" => {
                    time_remaining=val.parse::<f64>().ok().filter(|v|v.is_finite() && *v>=0.);
                    score_clock_valid &= time_remaining.is_some();
                }
                "Pause Count" => {
                    pause_count = val.parse::<usize>().ok();
                    summary.pause_detected |= pause_count.is_some_and(|n| n > 0);
                    sector_input_valid &= pause_count == Some(0);
                }
                "Pause Duration" => {
                    pause_duration = val
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite() && *v >= 0.0);
                    summary.pause_detected |= pause_duration.is_some_and(|t| t > 0.0);
                    sector_input_valid &= pause_duration == Some(0.0);
                }
                "Score" => {
                    if let Some(sc) = val.parse::<f32>().ok().filter(|v| v.is_finite()) {
                        score_seen = true;
                        summary.official_score = sc;
                    }
                }
                "Kills" => {
                    csv_kills = csv_count(val);
                    sector_input_valid &= csv_kills.is_some();
                }
                "Hit Count" => {
                    count_rows_unique &= hit_count.replace(csv_count(val)).is_none();
                }
                "Miss Count" => {
                    count_rows_unique &= miss_count.replace(csv_count(val)).is_none();
                }
                "Challenge End" => {
                    challenge_end_sec = parse_hms_to_sec_of_day(val);
                    sector_input_valid &= challenge_end_sec.is_some();
                }
                "Challenge Start" => {
                    challenge_start_sec = parse_hms_to_sec_of_day(val);
                }
                "Fight Time" => {
                    fight_time_sec = parse_duration_seconds(val);
                }
                _ => {}
            }
        }
    }

    summary.pauses = pause_count.zip(pause_duration);
    summary.pause_detected |= pause_count.is_some_and(|n| n > 0)
        || pause_duration.is_some_and(|t| t > 0.0);
    if !score_seen || summary.scenario_name.is_empty() {
        return Err("Incomplete stats summary".into());
    }
    let totals = hit_count
        .flatten()
        .zip(miss_count.flatten())
        .and_then(|(h, m)| Some((h.checked_add(m)?, h)));
    let table = weapon_totals.filter(|_| weapon_rows > 0);
    // Snapshot before the display summary is enriched/overwritten with CSV counts.
    let expected = (summary.official_shots_fired, summary.official_shots_hit);
    let has_summary_counts = hit_count.is_some() || miss_count.is_some();
    let counts_agree = summary.perf_file_matched && expected.0 > 0 && count_rows_unique
        && (has_summary_counts || weapon_rows > 0)
        && (!has_summary_counts || totals == Some(expected))
        && (weapon_rows == 0 || table == Some(expected));
    if let Some((fired, hits)) = totals.or_else(|| {
        table.filter(|_| !summary.perf_file_matched || summary.official_shots_fired == 0)
    }) {
        if fired == 0
            && summary.perf_file_matched
            && (summary.official_shots_fired > 0 || summary.official_shots_hit > 0)
        {
            eprintln!(
                "成绩表零计数与官方成绩冲突，保留官方开火和命中数：{}",
                path.display()
            );
        } else {
            summary.official_shots_fired = fired;
            summary.official_shots_hit = hits;
        }
    } else if !summary.perf_file_matched {
        return Err("成绩表缺少完整有效的开火和命中数".into());
    } else if hit_count.is_some() || miss_count.is_some() {
        eprintln!(
            "成绩表的命中或未命中计数缺失、非法或越界，保留官方计数：{}",
            path.display()
        );
    }

    let rows = u32::try_from(kill_times.len()).map_err(|_| "击杀行数越界")?;
    if rows > 0 && csv_kills.is_some_and(|k| k != rows) {
        eprintln!(
            "击杀汇总与有效行数不一致：汇总 {:?}，有效行 {}，文件 {}",
            csv_kills,
            rows,
            path.display()
        );
    }
    if let Some(total) = csv_kills.or((rows > 0).then_some(summary.official_kills)) {
        summary.official_kills = total.max(rows);
        summary.official_kills_verified = true;
    }

    let since_start =
        |time: f64| challenge_start_sec.map(|start| (time - start).rem_euclid(86_400.0));
    summary.csv_kill_timestamps_ms = kill_times
        .values()
        .filter_map(|&t| since_start(t))
        .map(|sec| (sec * 1000.0).round())
        .collect();
    let paused = pause_duration.unwrap_or(0.0);
    let fight = fight_time_sec.filter(|s| is_usable_csv_duration(*s));
    let end = challenge_end_sec.and_then(since_start);
    let last_kill = summary.csv_kill_timestamps_ms.last().map(|ms| ms / 1000.0);
    let active = end
        .or(last_kill)
        .map(|s| s - paused)
        .filter(|s| is_usable_csv_duration(*s));
    summary.csv_wall_duration_sec = active.unwrap_or(0.0);
    summary.csv_fight_time_sec = fight.unwrap_or(0.0);

    // 有明确结束时间就按墙钟扣暂停；否则末杀只提供下界，不能截掉后续开火。
    // 没有 Fight Time 时保留普通计时局的 .perf，长预算局仍允许按末杀估算。
    let actual = match (end, active, fight) {
        (None, Some(kill), Some(fight)) => Some(kill.max(fight)),
        (None, Some(kill), None) if summary.perf_file_matched && summary.duration_sec <= 300.0 => {
            Some(kill.max(summary.duration_sec))
        }
        _ => active.or(fight),
    };
    if let Some(actual) = actual {
        if summary.wall_end_epoch_ms.is_none() {
            if let Some(start) = parse_iso8601_epoch_ms(&summary.timestamp_utc) {
                let wall_ms = ((actual + paused) * 1000.0).round() as u64;
                summary.wall_end_epoch_ms = i64::try_from(start.saturating_add(wall_ms)).ok();
            }
        }
        let old = summary.duration_sec;
        // CSV 兜底的默认 60s 并非实测，不参与 .perf 的 5s 容差判断。
        if !summary.perf_file_matched || (old - actual).abs() > 5.0 {
            summary.scenario_budget_sec = if old > actual + 5.0 { old } else { 0.0 };
            summary.duration_sec = actual;
        }
    }

    // Normal exports often omit Challenge End. A genuine late .perf sample and
    // explicit zero pauses prove the first 50 s, not silence after the last tick.
    let no_pauses = pause_count == Some(0) && pause_duration == Some(0.0);
    let aligned_end = end.zip(fight).is_some_and(|(end, active)| (end-active).abs() < 0.002)
        && pause_count.is_none_or(|n| n == 0) && pause_duration.is_none_or(|t| t == 0.0)
        && (!unique_clock_fields.contains("Pause Count") || pause_count.is_some())
        && (!unique_clock_fields.contains("Pause Duration") || pause_duration.is_some());
    // Stats names carry the local completion/write time truncated to whole seconds.
    // Compare its time of day to the CSV's own local start (UTC header/mtime are not substitutes).
    let file_elapsed = path.file_name().and_then(|n|n.to_str())
        .and_then(|s|s.strip_suffix(" Stats.csv")).and_then(|s|s.rsplit_once(" - Challenge - "))
        .and_then(|(_,s)|s.rsplit_once('-')).filter(|(date,t)|date.len()==10 && t.len()==8)
        .and_then(|(_,t)|parse_hms_to_sec_of_day(&t.replace('.',":"))).and_then(since_start);
    let score_proof = HistoryCsvProof {
        pb_rules: pb_settings.finish(),
        chart_hash_matches: summary.perf_file_matched && !summary.scenario_hash.is_empty()
            && score_clock_valid && unique_clock_fields.contains("Hash"),
        chart_no_pause: no_pauses,
        chart_fired_conflict: (has_summary_counts && totals.is_none_or(|p|p.0!=expected.0))
            || (weapon_rows>0 && table.is_none_or(|p|p.0!=expected.0)) || !count_rows_unique,
        chart_hits_conflict: (has_summary_counts && totals.is_none_or(|p|p.1!=expected.1))
            || (weapon_rows>0 && table.is_none_or(|p|p.1!=expected.1)) || !count_rows_unique,
        chart_score_matches: score_seen && original_perf_score.is_finite() && summary.official_score.is_finite()
            && (f64::from(original_perf_score)-f64::from(summary.official_score)).abs()
                <= 0.0001_f64.max(f64::from(original_perf_score.abs().max(summary.official_score.abs()))*1e-5),
        kill_sectors: 0,
        has_score_clock: score_clock_valid && unique_clock_fields.contains("Scenario")
            && challenge_start_sec.is_some() && (no_pauses || aligned_end)
            && (!unique_clock_fields.contains("Challenge End") || end.is_some()),
        end_seconds: end, time_remaining, file_elapsed,
        reconciled_counts_no_pause: counts_agree && no_pauses,
    };
    if minute == MinuteClock::Unknown || !sector_input_valid || rows == 0
        || perf_kills != Some(rows) || csv_kills.is_some_and(|n| n != rows)
        || !kill_times.keys().copied().eq(1..=rows) { return Ok(score_proof); }
    let kill_sectors = match end {
        Some(elapsed) if (59.999..=60.1).contains(&elapsed)
            && (no_pauses || fight.is_some_and(|active| (elapsed - active).abs() < 0.002)) => 6,
        None if minute == MinuteClock::ReachedLastTick && no_pauses => 5,
        _ => 0,
    };
    Ok(HistoryCsvProof {kill_sectors, ..score_proof})
}

#[allow(dead_code)]
enum PbValue<'a> {
    Varint(u64),
    Fixed64(f64),
    Bytes(&'a [u8]),
    Fixed32(f32),
}

fn read_varint(buf: &[u8], mut i: usize) -> Result<(u64, usize), String> {
    let mut val = 0u64;
    let mut shift = 0u32;
    while i < buf.len() {
        let b = buf[i];
        i += 1;
        if shift == 63 && b > 1 {
            return Err("变长整数越界".into());
        }
        val |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Ok((val, i));
        }
        shift += 7;
        if shift >= 64 {
            return Err("Protobuf varint overflow".to_string());
        }
    }
    Err("Unexpected EOF in protobuf varint".to_string())
}

fn parse_pb_fields(buf: &[u8]) -> Result<Vec<(u32, u8, PbValue<'_>)>, String> {
    let mut i = 0usize;
    let mut out = Vec::new();
    while i < buf.len() {
        let (tag, next_i) = read_varint(buf, i)?;
        i = next_i;
        if !(1..=0x1fff_ffff).contains(&(tag >> 3)) {
            return Err("字段编号越界".into());
        }
        let field_num = (tag >> 3) as u32;
        let wire_type = (tag & 7) as u8;
        match wire_type {
            0 => {
                let (v, ni) = read_varint(buf, i)?;
                i = ni;
                out.push((field_num, wire_type, PbValue::Varint(v)));
            }
            1 => {
                if i + 8 > buf.len() {
                    return Err("EOF in fixed64".to_string());
                }
                let v = f64::from_le_bytes(buf[i..i + 8].try_into().unwrap());
                i += 8;
                out.push((field_num, wire_type, PbValue::Fixed64(v)));
            }
            2 => {
                let (len, ni) = read_varint(buf, i)?;
                i = ni;
                let end = usize::try_from(len)
                    .ok()
                    .and_then(|n| i.checked_add(n))
                    .ok_or("字段长度越界")?;
                if end > buf.len() {
                    return Err("EOF in length-delimited field".to_string());
                }
                out.push((field_num, wire_type, PbValue::Bytes(&buf[i..end])));
                i = end;
            }
            5 => {
                if i + 4 > buf.len() {
                    return Err("EOF in fixed32".to_string());
                }
                let v = f32::from_le_bytes(buf[i..i + 4].try_into().unwrap());
                i += 4;
                out.push((field_num, wire_type, PbValue::Fixed32(v)));
            }
            _ => return Err(format!("Unsupported protobuf wire type {}", wire_type)),
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // ---- 测试辅助：临时目录与 protobuf 编码 ----

    #[test]
    fn personal_sector_clock_needs_an_independent_complete_unpaused_round() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-sector-clock-").unwrap();
        let path = dir.path().join("trial Stats.csv");
        let verify = |extra: &str, rows: &str, raw: u32| {
            let csv = format!("Scenario,Pasu\nScore,2\nChallenge Start,23:59:30.000\n{extra}\n\nKill #,Timestamp\n{rows}\n");
            fs::write(&path, csv).unwrap();
            let mut s = OfficialPerfSummary {
                perf_file_matched: true,
                official_kills_verified: true,
                official_kills: raw,
                ..Default::default()
            };
            enrich_for_history(&path, &mut s, MinuteClock::Declared).unwrap() == 6
        };
        let rows = "1,23:59:39.999\n2,23:59:40.000";
        let closed = "Challenge End,00:00:30.000\nPause Count,0\nPause Duration,0";
        assert!(verify(closed, rows, 2));
        assert!(verify(&format!("{closed}\nFight Time,3.883"), rows, 2));
        assert!(!verify(
            "Fight Time,60\nPause Count,0\nPause Duration,0",
            rows,
            2
        ));
        assert!(!verify(
            "Challenge End,00:00:28.000\nFight Time,60",
            rows,
            2
        ));
        assert!(!verify(
            "Challenge End,00:00:30.020\nFight Time,60.02\nPause Count,1\nPause Duration,0.02",
            rows,
            2
        ));
        assert!(!verify(
            "Challenge End,00:00:30.000\nFight Time,60\nPause Count,bad",
            rows,
            2
        ));
        assert!(!verify(&format!("{closed}\nKills,1"), rows, 2));
        assert!(!verify(closed, rows, 1));
        assert!(!verify(closed, "1,23:59:39.999\n3,23:59:40.000", 2));
        assert!(!verify(closed, "1,23:59:35\n1,23:59:36\n2,23:59:55", 2));
    }

    #[test]
    fn sector_budget_never_confuses_fallbacks_or_paused_and_scaled_sessions_with_an_observed_minute() {
        fn sample(dur: Option<f32>, scale: Option<f32>, timed: f32, alt: bool) -> MinuteClock {
            let mut params = vec![];
            for (tag, v) in [(1, dur), (10, scale)] {
                if let Some(v) = v {
                    params.push(tag * 8 + 5);
                    params.extend(v.to_le_bytes());
                }
            }
            let mut header = vec![];
            put_bytes_field(&mut header, 1, b"Pasu");
            put_bytes_field(&mut header, 5, &params);
            let mut blob = vec![];
            put_bytes_field(&mut blob, 1, &header);
            let mut event = vec![0x0d];
            event.extend(timed.to_le_bytes());
            if alt {
                put_bytes_field(&mut event, 18, &[]);
            }
            put_bytes_field(&mut blob, 2, &event);
            parse_perf_proto_detailed(&blob, false)
                .unwrap()
                .minute_clock
        }
        use MinuteClock::*;
        assert_eq!(sample(None, None, 59.99, false), Unknown);
        assert_eq!(sample(Some(60.), Some(0.75), 59.99, false), Unknown);
        assert_eq!(sample(Some(60.), None, 58., false), Declared);
        assert_eq!(sample(Some(60.), None, 60.5, false), Unknown);
        assert_eq!(sample(Some(60.), None, 59.99, true), Unknown);
        assert_eq!(sample(Some(60.), None, 59.99, false), ReachedLastTick);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!(
            "kw_perf_test_{}_{}_{}",
            tag,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn put_varint(buf: &mut Vec<u8>, mut v: u64) {
        loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            if v == 0 {
                buf.push(b);
                break;
            }
            buf.push(b | 0x80);
        }
    }

    fn put_bytes_field(buf: &mut Vec<u8>, field: u32, data: &[u8]) {
        put_varint(buf, ((field as u64) << 3) | 2);
        put_varint(buf, data.len() as u64);
        buf.extend_from_slice(data);
    }

    fn put_varint_field(buf: &mut Vec<u8>, field: u32, v: u64) {
        put_varint(buf, (field as u64) << 3);
        put_varint(buf, v);
    }

    /// 构造与 KovaaK's performance.proto v1 线格式一致的合成 `.perf` 字节流。
    pub(crate) fn build_perf_bytes(
        scenario: &str,
        hash: &str,
        ts_ms: u64,
        duration: f32,
        (fired, hit): (u64, u64),
        score: f32,
        kills: u64,
    ) -> Vec<u8> {
        let mut header = Vec::new();
        put_bytes_field(&mut header, 1, scenario.as_bytes());
        put_bytes_field(&mut header, 2, hash.as_bytes());
        put_varint_field(&mut header, 3, ts_ms);
        let mut params = Vec::new();
        params.push(0x0D); // field 1, wire type 5 (fixed32)
        params.extend_from_slice(&duration.to_le_bytes());
        put_bytes_field(&mut header, 5, &params);

        let event = |field: u32, inner: &[u8]| -> Vec<u8> {
            let mut e = Vec::new();
            put_bytes_field(&mut e, field, inner);
            e
        };
        let mut fired_inner = Vec::new();
        put_varint_field(&mut fired_inner, 1, fired);
        let mut hit_inner = Vec::new();
        put_varint_field(&mut hit_inner, 1, hit);
        let mut score_inner = Vec::new();
        score_inner.push(0x0D);
        score_inner.extend_from_slice(&score.to_le_bytes());
        let mut kills_inner = Vec::new();
        put_varint_field(&mut kills_inner, 1, kills);

        let mut blob = Vec::new();
        put_bytes_field(&mut blob, 1, &header);
        put_bytes_field(&mut blob, 2, &event(2, &fired_inner));
        put_bytes_field(&mut blob, 2, &event(3, &hit_inner));
        put_bytes_field(&mut blob, 2, &event(7, &score_inner));
        put_bytes_field(&mut blob, 2, &event(8, &kills_inner));
        blob
    }

    /// A complete synthetic modern, fixed-budget, real-time score stream.
    pub(crate) fn build_sector_perf(ts:u64, kills:u32, score:f32, scored_second:usize)->Vec<u8>{
        let mut h=Vec::new();put_bytes_field(&mut h,1,b"Pasu");put_bytes_field(&mut h,2,b"v1");
        put_varint_field(&mut h,3,ts);put_varint_field(&mut h,4,1);
        let mut params=vec![0x0d];params.extend(60f32.to_le_bytes());params.push(0x55);params.extend(1f32.to_le_bytes());
        put_bytes_field(&mut h,5,&params);let mut out=Vec::new();put_bytes_field(&mut out,1,&h);
        for sec in 0..60 {
            let mut e=vec![0x0d];e.extend((sec as f32+0.99).to_le_bytes());
            if sec==scored_second{
                for (field,n) in [(2,kills+5),(3,kills),(8,kills)] {
                    let mut val=Vec::new();put_varint_field(&mut val,1,n.into());put_bytes_field(&mut e,field,&val);
                }
                let mut val=vec![0x0d];val.extend(score.to_le_bytes());put_bytes_field(&mut e,7,&val);
            }
            put_bytes_field(&mut out,2,&e);
        }
        out
    }

    fn write_perf(dir: &Path, stem: &str, ts_ms: u64, fired: u64, hit: u64) -> PathBuf {
        let p = dir.join(format!("{} Performance.perf", stem));
        let bytes = build_perf_bytes(
            "1wall 6targets small",
            "7378a811",
            ts_ms,
            60.0,
            (fired, hit),
            896.0952,
            hit,
        );
        fs::write(&p, bytes).unwrap();
        p
    }

    fn write_csv(dir: &Path, stem: &str) -> PathBuf {
        let p = dir.join(format!("{} Stats.csv", stem));
        fs::write(
            &p,
            "Scenario,1wall 6targets small\nScore,896.0952\nKills,97\nHit Count,97\nMiss Count,8\n",
        )
        .unwrap();
        p
    }

    #[test]
    fn proto_uses_numbered_payload_and_rejects_malformed_known_events() {
        let make = |kind, payload: &[u8]| {
            let mut header = Vec::new();
            put_bytes_field(&mut header, 1, b"demo");
            let mut blob = Vec::new();
            put_bytes_field(&mut blob, 1, &header);
            let mut event = Vec::new();
            put_bytes_field(&mut event, kind, payload);
            put_bytes_field(&mut blob, 2, &event);
            blob
        };
        let mut inner = Vec::new();
        put_varint_field(&mut inner, 9, 99);
        put_varint_field(&mut inner, 1, 3);
        let parsed = parse_perf_proto(&make(2, &inner)).unwrap();
        assert_eq!(parsed.official_shots_fired, 3);
        assert!(!parsed.official_kills_verified);
        assert!(
            parse_perf_proto(&make(8, &[]))
                .unwrap()
                .official_kills_verified
        );
        assert!(parse_perf_proto(&make(99, &[0xff])).is_ok());
        for invalid in [&[0x08, 0x80][..], &[0x0a, 1, 0], &[0x48, 42]] {
            assert!(parse_perf_proto(&make(3, invalid)).is_err());
        }
        let mut overflow = Vec::new();
        put_varint_field(&mut overflow, 1, u64::from(u32::MAX) + 1);
        assert!(parse_perf_proto(&make(2, &overflow)).is_err());
    }

    #[test]
    fn csv_reordered_weapon_columns_and_midnight_kill_rows() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-stats-").unwrap();
        let path = dir.path().join("Stats.csv");
        fs::write(
            &path,
            "Scenario,demo\nScore,1\nChallenge Start,23:59:58\nPause Duration,1\nPause Count,1\n\n\
            Damage Done,Hit Count,Weapon,Miss Count\n88,3,\"a,b\",2\n9,2,b,1\n\n\
            Kill #,Timestamp,Target\n1,23:59:59.000,a\n2,00:00:01.000,b\n2,00:00:01.000,b\n",
        )
        .unwrap();
        let mut s = OfficialPerfSummary {
            duration_sec: 1000.0,
            timestamp_utc: "2026-01-01T23:59:58Z".into(),
            ..Default::default()
        };
        enrich_from_stats_csv(&path, &mut s).unwrap();
        assert_eq!((s.official_shots_fired, s.official_shots_hit), (8, 5));
        assert_eq!((s.official_kills, s.official_kills_verified), (2, true));
        assert_eq!(s.csv_kill_timestamps_ms, [1000.0, 3000.0]);
        assert_eq!((s.duration_sec, s.scenario_budget_sec), (2.0, 1000.0));
        assert_eq!(
            perf_end_epoch_ms(&s),
            parse_iso8601_epoch_ms("2026-01-02T00:00:01Z")
        );
    }

    #[test]
    fn last_kill_does_not_cut_off_the_rest_of_the_round() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-nonkill-").unwrap();
        let csv = dir.path().join("Stats.csv");
        for (budget, kill, extra, expected) in [
            (60.0, 48, "Fight Time,60\n", 60.0),
            (60.0, 56, "Fight Time,60\n", 60.0),
            (60.0, 48, "", 60.0),
            (1000.0, 48, "Fight Time,60\n", 60.0),
            (1000.0, 48, "Fight Time,50\n", 50.0),
            (60.0, 48, "Challenge End,12:00:49\nFight Time,60\n", 49.0),
        ] {
            fs::write(
                &csv,
                format!(
                    "Scenario,Demo\nScore,1\nChallenge Start,12:00:00\n{extra}\
                     Kills,1\nHit Count,1\nMiss Count,59\n\nKill #,Timestamp,Target\n1,12:00:{kill},A\n"
                ),
            )
            .unwrap();
            let mut summary = OfficialPerfSummary {
                perf_file_matched: true,
                duration_sec: budget,
                timestamp_utc: "2026-01-01T12:00:00Z".to_owned(),
                ..Default::default()
            };
            enrich_from_stats_csv(&csv, &mut summary).unwrap();
            assert_eq!(summary.csv_kill_timestamps_ms, [kill as f64 * 1000.0]);
            assert_eq!(summary.duration_sec, expected, "budget={budget}, {extra}");
            let start = parse_iso8601_epoch_ms(&summary.timestamp_utc).unwrap();
            assert_eq!(perf_end_epoch_ms(&summary), Some(start + (expected * 1000.0) as u64));
        }
    }

    #[test]
    fn csv_distinguishes_absent_invalid_placeholder_and_measured_zero() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-counts-").unwrap();
        let path = dir.path().join("Stats.csv");
        for value in ["", "-1", "0.8", "NaN", "inf", "4294967296", "0"] {
            fs::write(
                &path,
                format!("Scenario,demo\nScore,0\nHit Count,{value}\nMiss Count,0\n"),
            )
            .unwrap();
            let mut matched = OfficialPerfSummary {
                perf_file_matched: true,
                official_shots_fired: 10,
                official_shots_hit: 8,
                ..Default::default()
            };
            enrich_from_stats_csv(&path, &mut matched).unwrap();
            assert_eq!(
                (matched.official_shots_fired, matched.official_shots_hit),
                (10, 8)
            );
            let mut csv_only = OfficialPerfSummary::default();
            assert_eq!(
                enrich_from_stats_csv(&path, &mut csv_only).is_ok(),
                value == "0"
            );
            assert!(!csv_only.official_kills_verified);
        }
        fs::write(
            &path,
            "Scenario,demo\nScore,1\nWeapon,Shots,Hits\na,3,2\nb,2.5,1\n",
        )
        .unwrap();
        assert!(enrich_from_stats_csv(&path, &mut OfficialPerfSummary::default()).is_err());
        fs::write(
            &path,
            "Scenario,demo\nScore,0\nHit Count,0\nMiss Count,0\nKills,0\n",
        )
        .unwrap();
        let mut s = OfficialPerfSummary::default();
        enrich_from_stats_csv(&path, &mut s).unwrap();
        assert!(s.official_kills_verified);
    }

    #[test]
    fn missing_long_budget_csv_is_not_known_at_deadline() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-late-").unwrap();
        let path = dir.path();
        let mut w = PerfWatcher::with_dirs(path.into(), path.into(), CSV_PERF_GRACE);
        let bytes = build_perf_bytes("Air", "", 1_795_900_000_000, 1000.0, (10, 9), 2.0, 0);
        fs::write(path.join("A Performance.perf"), bytes).unwrap();
        let now = Instant::now();
        assert!(w.poll_new_rounds_at(now).is_empty());
        let rounds = w.poll_new_rounds_at(now + CSV_PERF_GRACE);
        assert_eq!(rounds.len(), 1);
        assert!(rounds[0].1.wall_end_epoch_ms.is_some());
        assert!(!w.known_csvs.contains(&path.join("A Stats.csv")));
        let csv = write_csv(path, "A");
        assert!(w.poll_new_rounds_at(now + CSV_PERF_GRACE).is_empty());
        assert!(w.poll_new_rounds_at(now + CSV_PERF_GRACE * 2).is_empty());
        assert!(w.known_csvs.contains(&csv));
        assert!(!is_usable_csv_duration(0.5));
        assert!(is_usable_csv_duration(0.51));
        assert!(!is_usable_csv_duration(f64::INFINITY));
    }

    // ---- ISO-8601 时间戳换算 ----

    #[test]
    fn test_iso8601_known_anchors() {
        assert_eq!(format_epoch_ms_iso8601(0), "1970-01-01T00:00:00Z");
        // 实机问题会话 EXAMPLE_EPOCH.json 的 perf 头时间戳
        assert_eq!(
            format_epoch_ms_iso8601(1795372990000),
            "2026-11-22T18:43:10Z"
        );
        assert_eq!(
            format_epoch_ms_iso8601(1795372683000),
            "2026-11-22T18:38:03Z"
        );
        // 闰年锚点：2000-02-29
        assert_eq!(
            format_epoch_ms_iso8601(951782400000),
            "2000-02-29T00:00:00Z"
        );
    }

    #[test]
    fn test_iso8601_seconds_defensive() {
        // 小于 1e11 的数值按秒解释（防御误传秒级时间戳）
        assert_eq!(
            format_epoch_ms_iso8601(951782400),
            "2000-02-29T00:00:00Z"
        );
        assert_eq!(
            format_epoch_ms_iso8601(1795372990),
            "2026-11-22T18:43:10Z"
        );
    }

    // ---- `.perf` 解析 ----

    #[test]
    fn test_parse_perf_protobuf_iso_and_counts() {
        let dir = temp_dir("parse");
        let p = write_perf(&dir, "ParseCase", 1795372990000, 105, 97);
        let s = parse_perf_protobuf(&p).unwrap();
        assert!(s.perf_file_matched);
        assert_eq!(s.timestamp_utc, "2026-11-22T18:43:10Z");
        assert_eq!(s.scenario_name, "1wall 6targets small");
        assert_eq!(s.scenario_hash, "7378a811");
        assert_eq!(s.official_shots_fired, 105);
        assert_eq!(s.official_shots_hit, 97);
        assert_eq!(s.official_kills, 97);
        assert!((s.official_score - 896.0952).abs() < 1e-3);
        assert!((s.duration_sec - 60.0).abs() < 1e-6);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_perf_proto_scales_duration_by_time_scale_and_guards_invalid_values() {
        let build_blob = |dur: f32, time_scale: Option<f32>| {
            let mut params = Vec::new();
            // field 1, wire type 5 (fixed32)
            params.push((1 << 3) | 5);
            params.extend_from_slice(&dur.to_le_bytes());
            if let Some(ts) = time_scale {
                // field 10, wire type 5 (fixed32)
                params.push((10 << 3) | 5);
                params.extend_from_slice(&ts.to_le_bytes());
            }
            let mut header = Vec::new();
            put_bytes_field(&mut header, 1, b"SmoothBot Invincible Goated 75%");
            put_bytes_field(&mut header, 5, &params);
            let mut blob = Vec::new();
            put_bytes_field(&mut blob, 1, &header);
            blob
        };

        // 1) 75% 慢放：f5.f1 = 45.0, f5.f10 = 0.75 -> 真实墙钟时长 60.0s
        let parsed = parse_perf_proto(&build_blob(45.0, Some(0.75))).unwrap();
        assert!((parsed.duration_sec - 60.0).abs() < 1e-4);

        // 2) 非法 time_scale（0.0 / NaN）安全回退 scale = 1.0，保留 45.0s 且无 NaN/Inf
        let zero_scale = parse_perf_proto(&build_blob(45.0, Some(0.0))).unwrap();
        assert!((zero_scale.duration_sec - 45.0).abs() < 1e-4);
        let nan_scale = parse_perf_proto(&build_blob(45.0, Some(f32::NAN))).unwrap();
        assert!((nan_scale.duration_sec - 45.0).abs() < 1e-4);
    }

    // ---- PerfWatcher 多 perf / CSV 宽限期 ----

    #[test]
    fn test_watcher_returns_all_new_perfs_in_order() {
        let root = temp_dir("multi");
        let perf_dir = root.join("perf");
        let stats_dir = root.join("stats");
        fs::create_dir_all(&perf_dir).unwrap();
        fs::create_dir_all(&stats_dir).unwrap();
        let mut w = PerfWatcher::with_dirs(perf_dir.clone(), stats_dir.clone(), Duration::from_secs(3));

        // 同一轮询间隔内落盘两个 perf（快速重开），旧实现会丢弃较早的一个
        write_perf(&perf_dir, "RunA - Challenge - 2026.11.22-01.00.00", 1795372683000, 102, 96);
        write_perf(&perf_dir, "RunB - Challenge - 2026.11.22-01.02.00", 1795372990000, 105, 97);

        let now = Instant::now();
        assert!(w.poll_new_rounds_at(now).is_empty());
        let summaries: Vec<_> = w
            .poll_new_rounds_at(now + COMPANION_CSV_GRACE)
            .into_iter()
            .map(|(_, summary)| summary)
            .collect();
        assert_eq!(summaries.len(), 2, "两个新 perf 都应返回，不得丢弃");
        assert_eq!(summaries[0].timestamp_utc, "2026-11-22T18:38:03Z");
        assert_eq!(summaries[1].timestamp_utc, "2026-11-22T18:43:10Z");
        assert_eq!(summaries[0].official_shots_fired, 102);
        assert_eq!(summaries[1].official_shots_fired, 105);
        assert!(w.poll_new_summary().is_empty(), "重复轮询不应重复产出");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn companion_csv_can_arrive_and_unlock_after_perf() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-perf-test-").unwrap();
        let path = dir.path();
        let mut w = PerfWatcher::with_dirs(path.into(), path.into(), CSV_PERF_GRACE);
        let now = Instant::now();
        write_perf(path, "round", 1_795_900_000_000, 3, 2);
        assert!(w.poll_new_rounds_at(now).is_empty());

        let csv = path.join("round Stats.csv");
        fs::write(
            &csv,
            "Scenario,demo\nScore,7\nHit Count,2\nMiss Count,1\nPause Count,1\nPause Duration,344\n",
        )
        .unwrap();
        let writer = fs::OpenOptions::new().write(true).open(csv).unwrap();
        assert!(w.poll_new_rounds_at(now + Duration::from_millis(250)).is_empty());
        drop(writer);

        let rounds = w.poll_new_rounds_at(now + Duration::from_millis(500));
        assert_eq!(rounds.len(), 1);
        assert_eq!(rounds[0].1.pauses, Some((1, 344.0)));
        assert!(rounds[0].1.perf_file_matched);
        assert!(w.poll_new_rounds_at(now + COMPANION_CSV_GRACE).is_empty());
    }

    #[test]
    fn unavailable_csv_times_out_without_blocking_the_next_round_or_emitting_twice() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-perf-test-").unwrap();
        let path = dir.path();
        let mut w = PerfWatcher::with_dirs(path.into(), path.into(), CSV_PERF_GRACE);
        let now = Instant::now();
        write_perf(path, "A", 1_795_900_000_000, 3, 2);
        fs::write(path.join("A Stats.csv"), "Scenario,demo\n").unwrap();
        write_perf(path, "B", 1_795_900_060_000, 105, 97);
        write_csv(path, "B");

        assert!(w.poll_new_rounds_at(now).is_empty());
        let at_deadline = w.poll_new_rounds_at(now + COMPANION_CSV_GRACE);
        assert_eq!(at_deadline.len(), 2);
        assert_eq!(at_deadline[0].0, "A");
        assert_eq!(at_deadline[0].1.official_shots_fired, 3);
        assert_eq!(at_deadline[1].0, "B");
        write_csv(path, "A");
        assert!(w.poll_new_rounds_at(now + CSV_PERF_GRACE).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn open_perf_is_retried_after_writer_closes() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-perf-test-").unwrap();
        let mut w = PerfWatcher::with_dirs(dir.path().into(), dir.path().into(), Duration::ZERO);
        let path = write_perf(dir.path(), "locked", 1_795_900_000_000, 3, 2);
        let writer = fs::OpenOptions::new().write(true).open(path).unwrap();
        assert!(w.poll_new_rounds().is_empty());
        drop(writer);
        assert_eq!(w.poll_new_rounds()[0].1.official_shots_fired, 3);
        assert!(w.poll_new_rounds().is_empty());
    }

    #[test]
    fn unfinished_scores_retry_and_csv_can_take_over() {
        let root = temp_dir("retry");
        let mut w = PerfWatcher::with_dirs(root.clone(), root.clone(), Duration::ZERO);
        fs::write(root.join("one Performance.perf"), []).unwrap();
        fs::write(root.join("two Performance.perf"), []).unwrap();
        fs::write(root.join("two Stats.csv"), "Scenario,test").unwrap();
        assert!(w.poll_new_rounds().is_empty());
        write_perf(&root, "one", 1_795_900_000_000, 3, 2);
        write_csv(&root, "two");
        let got = w.poll_new_rounds();
        assert_eq!(got.len(), 2);
        assert!(got[0].1.perf_file_matched);
        assert!(!got[1].1.perf_file_matched);
        write_perf(&root, "two", 1_795_900_000_000, 3, 2);
        assert!(w.poll_new_rounds().is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn test_csv_fallback_waits_for_grace() {
        let root = temp_dir("grace");
        let perf_dir = root.join("perf");
        let stats_dir = root.join("stats");
        fs::create_dir_all(&perf_dir).unwrap();
        fs::create_dir_all(&stats_dir).unwrap();

        // 宽限期 60s：CSV 单独落盘时不应立即兜底导出
        let mut w = PerfWatcher::with_dirs(perf_dir.clone(), stats_dir.clone(), Duration::from_secs(60));
        write_csv(&stats_dir, "GraceCase");
        assert!(w.poll_new_summary().is_empty(), "宽限期内不得提前兜底排空");

        // 宽限期内 perf 到达：只走 perf 路径，且用 CSV 富化分数
        write_perf(&perf_dir, "GraceCase", 1795372990000, 105, 97);
        let s = w.poll_new_summary();
        assert_eq!(s.len(), 1);
        assert!(s[0].perf_file_matched);
        assert_eq!(s[0].official_shots_fired, 105);
        assert!((s[0].official_score - 896.0952).abs() < 1e-3);
        assert!(w.poll_new_summary().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_csv_fallback_after_grace_and_late_perf_suppressed() {
        let root = temp_dir("fallback");
        let perf_dir = root.join("perf");
        let stats_dir = root.join("stats");
        fs::create_dir_all(&perf_dir).unwrap();
        fs::create_dir_all(&stats_dir).unwrap();

        // 宽限期 0：模拟 perf 确实缺席，CSV 兜底导出
        let mut w = PerfWatcher::with_dirs(perf_dir.clone(), stats_dir.clone(), Duration::ZERO);
        write_csv(&stats_dir, "LateCase");
        let s = w.poll_new_summary();
        assert_eq!(s.len(), 1);
        assert!(!s[0].perf_file_matched, "仅 CSV 兜底时应如实标记未匹配 perf");
        assert_eq!(s[0].official_shots_hit, 97);
        assert_eq!(s[0].official_shots_fired, 105); // 97 命中 + 8 脱靶
        assert!(s[0].timestamp_utc.ends_with('Z') && s[0].timestamp_utc.contains('T'));

        // 迟到的 perf 不再二次导出（防止错误消费下一回合 stash）
        write_perf(&perf_dir, "LateCase", 1795372990000, 105, 97);
        assert!(w.poll_new_summary().is_empty(), "已兜底回合的迟到 perf 应被抑制");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_stem_suffix_strip_exact() {
        // 场景名以 'e'/'c' 等字符结尾时，旧 trim_end_matches 会误删尾部字符
        assert_eq!(
            PerfWatcher::stem_of("Smoothsphere Performance.perf", " Performance.perf"),
            "Smoothsphere"
        );
        assert_eq!(
            PerfWatcher::stem_of("B180T Voltaic Easy Slower Stats.csv", " Stats.csv"),
            "B180T Voltaic Easy Slower"
        );
    }

    // ---- 对账帧窗选择 ----

    fn frame(t_ms: f64, shots: u32) -> WorldFrameSnapshot {
        WorldFrameSnapshot {
            timestamp_ms: t_ms,
            shots_fired_total: shots,
            ..Default::default()
        }
    }

    #[test]
    fn test_stash_direct_match() {
        let stash: Vec<_> = (0..100).map(|i| frame(i as f64 * 2.0, (i / 2) as u32)).collect();
        // 100 帧、末帧 shots=49 → span=49
        assert!(stash_matches_perf(&stash, 1000.0, 49));
        assert!(stash_matches_perf(&stash, 1000.0, 50), "±1 边界容差");
        assert!(!stash_matches_perf(&stash, 1000.0, 80));
        assert!(!stash_matches_perf(&stash, 20_000.0, 49), "超龄 stash 不得直接匹配");
        assert!(!stash_matches_perf(&[], 100.0, 0));
    }

    #[test]
    fn test_pick_merges_split_run() {
        // 回放瓶颈 1：同一回合被拆成 stash（前 36s，0→64 发）与 ring（后 24s，64→105 发）
        let stash: Vec<_> = (0..100).map(|i| frame(i as f64 * 360.0, (i * 64 / 99) as u32)).collect();
        let ring: Vec<_> = (0..100).map(|i| frame(36_000.0 + i as f64 * 240.0, 64 + (i * 41 / 99) as u32)).collect();
        let pick = pick_frames_for_perf(Some((4000.0, stash)), ring, 105);
        assert_eq!(span_shots(&pick.frames), 105, "合并后应恢复完整 105 发");
        assert!(pick.ring_leftover.is_empty());
        assert!(pick.reason.contains("合并"));
        // 时间戳必须保持单调递增
        assert!(pick.frames.windows(2).all(|w| w[1].timestamp_ms >= w[0].timestamp_ms));
    }

    #[test]
    fn test_pick_ring_when_stash_orphan() {
        // stash 是上一回合孤儿（span=102），ring 才是本局（span=105）
        let stash: Vec<_> = (0..50).map(|i| frame(i as f64 * 2.0, (i * 102 / 49) as u32)).collect();
        let ring: Vec<_> = (0..50).map(|i| frame(100_000.0 + i as f64 * 2.0, (i * 105 / 49) as u32)).collect();
        let pick = pick_frames_for_perf(Some((1000.0, stash)), ring, 105);
        assert_eq!(span_shots(&pick.frames), 105);
        assert!(pick.reason.contains("ring 与官方"));
    }

    #[test]
    fn test_pick_stash_pushback_ring() {
        // ring 是下一回合的前几帧（span 很小），stash 才是本局完整帧窗
        let stash: Vec<_> = (0..50).map(|i| frame(i as f64 * 2.0, (i * 105 / 49) as u32)).collect();
        let ring: Vec<_> = (0..10).map(|i| frame(200_000.0 + i as f64 * 2.0, i as u32)).collect();
        let pick = pick_frames_for_perf(Some((1000.0, stash)), ring, 105);
        assert_eq!(span_shots(&pick.frames), 105);
        assert_eq!(pick.ring_leftover.len(), 10, "未选用的 ring 帧必须推回缓冲");
    }

    #[test]
    fn test_pick_expired_stash_dropped() {
        let stash: Vec<_> = (0..50).map(|i| frame(i as f64 * 2.0, (i * 105 / 49) as u32)).collect();
        let ring: Vec<_> = (0..50).map(|i| frame(300_000.0 + i as f64 * 2.0, (i * 98 / 49) as u32)).collect();
        let pick = pick_frames_for_perf(Some((200_000.0, stash)), ring, 98);
        assert_eq!(span_shots(&pick.frames), 98, "过期 stash 应被丢弃，使用 ring");
        assert!(pick.reason.contains("无 stash"));
    }

    #[test]
    fn test_stats_csv_corrects_scenario_budget_to_actual_duration() {
        assert!((parse_hms_to_sec_of_day("09:17:20.621").unwrap() - (9.0 * 3600.0 + 17.0 * 60.0 + 20.621)).abs() < 1e-6);
        assert!(
            (parse_duration_seconds("69.773003").unwrap() - 69.773003).abs() < 1e-6,
            "实机 Stats.csv 的 Fight Time 是纯秒数，不能只支持 HH:MM:SS"
        );
        let dir = temp_dir("stats-duration");
        let csv = dir.join("Air Pure - Challenge - 2026.11.30-09.17.20 Stats.csv");
        std::fs::write(
            &csv,
            "\
Scenario,Air Pure Easier No UFO
Score,4000
Kills,4
Hit Count,4000
Miss Count,2777
Challenge Start,09:16:08.596
Challenge End,09:17:20.621
Fight Time,00:01:09.773

Kill #,Timestamp,Target,Weapon,Distance,Fight Time
1,09:16:25.075,Target 1,Default,10.0,00:00:16.479
2,09:16:42.683,Target 2,Default,10.0,00:00:34.087
3,09:17:02.915,Target 3,Default,10.0,00:00:54.319
4,09:17:20.621,Target 4,Default,10.0,00:01:12.025
",
        )
        .unwrap();
        let mut summary = OfficialPerfSummary {
            duration_sec: 1000.0,
            ..Default::default()
        };
        enrich_from_stats_csv(&csv, &mut summary).unwrap();
        assert!(
            (summary.duration_sec - 72.025).abs() < 1e-6,
            "实际时长应为 72.025s，得到 {}",
            summary.duration_sec
        );
        assert!(
            (summary.scenario_budget_sec - 1000.0).abs() < 1e-6,
            "原始 .perf 预算必须留存到 scenario_budget_sec"
        );
        assert!((summary.csv_wall_duration_sec - 72.025).abs() < 1e-6);
        assert!((summary.csv_fight_time_sec - 69.773).abs() < 1e-6);
    }

    /// P0-2 反例：60s 对局中途暂停 344s 时，`Challenge Start → 末次击杀` 的墙钟跨度为 402s，
    /// 必须扣除 `Pause Duration` 还原为 58s，否则 `duration_sec` 被改写后与暂停折叠后的
    /// 帧序列口径冲突，导致报告时长、SPM/KPS 与回放对齐同时失真。
    #[test]
    fn test_stats_csv_wall_duration_excludes_pause_time() {
        let dir = temp_dir("stats-pause");
        let csv = dir.join("1wall 6targets small - Challenge - 2026.11.30-12.00.00 Stats.csv");
        std::fs::write(
            &csv,
            "\
Scenario,1wall 6targets small
Score,95
Kills,95
Hit Count,95
Miss Count,60
Challenge Start,12:00:00.000
Pause Count,1
Pause Duration,344.0
Fight Time,60.0

Kill #,Timestamp,Target,Weapon,Distance,Fight Time
95,12:06:42.000,Target 1,Default,10.0,00:00:58.000
",
        )
        .unwrap();
        let mut summary = OfficialPerfSummary {
            duration_sec: 60.0,
            ..Default::default()
        };
        enrich_from_stats_csv(&csv, &mut summary).unwrap();
        assert!(
            (summary.csv_wall_duration_sec - 58.0).abs() < 1e-6,
            "墙钟跨度 402s 扣除 344s 暂停后应为 58s，得到 {}",
            summary.csv_wall_duration_sec
        );
        assert!(
            (summary.duration_sec - 60.0).abs() < 1e-6,
            "与 `.perf` 偏差在 5s 内时不得被暂停墙钟跨度覆写，得到 {}",
            summary.duration_sec
        );
        assert_eq!(summary.pauses, Some((1, 344.0)));
    }

    #[test]
    fn test_parse_steam_library_folders_vdf() {
        let vdf = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
	}
	"1"
	{
		"path"		"E:\\Games\\SteamLibrary"
	}
}
"#;
        let libs = parse_steam_library_folders(vdf);
        assert_eq!(
            libs,
            vec![
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r"E:\Games\SteamLibrary"),
            ]
        );
    }

    #[test]
    fn test_parse_reg_query_sz_value_normalizes_steam_path() {
        let stdout = "\r\nHKEY_CURRENT_USER\\Software\\Valve\\Steam\r\n    SteamPath    REG_SZ    d:/soft/My Steam\r\n";
        assert_eq!(
            parse_reg_query_sz_value(stdout, "SteamPath").as_deref(),
            Some(r"d:\soft\My Steam")
        );
        assert_eq!(parse_reg_query_sz_value(stdout, "MissingKey"), None);
    }

    #[test]
    fn test_game_dir_from_exe_path_locates_parent_with_perf_dir() {
        let root = temp_dir("exe-path-backtrack");
        let game_dir = root.join("FPSAimTrainer").join("FPSAimTrainer");
        let perf_dir = game_dir.join("performances");
        let exe_dir = game_dir.join("Binaries").join("Win64");
        fs::create_dir_all(&perf_dir).unwrap();
        fs::create_dir_all(&exe_dir).unwrap();
        let exe_path = exe_dir.join("FPSAimTrainer-Win64-Shipping.exe");
        fs::write(&exe_path, b"").unwrap();

        assert_eq!(game_dir_from_exe_path(&exe_path), Some(game_dir));
    }

    #[test]
    fn test_fresh_install_dir_without_perf_or_stats_is_recognized() {
        let root = temp_dir("fresh-install");
        let outer = root.join("FPSAimTrainer");
        let inner = outer.join("FPSAimTrainer");
        let bin_dir = inner.join("Binaries").join("Win64");
        fs::create_dir_all(&bin_dir).unwrap();
        let exe_path = bin_dir.join("FPSAimTrainer-Win64-Shipping.exe");
        fs::write(&exe_path, b"").unwrap();

        // 即使还没有 stats/performances 文件夹，选外层或内层目录都应归一识别为内层 FPSAimTrainer
        assert!(is_valid_kovaaks_game_dir(&outer));
        assert!(is_valid_kovaaks_game_dir(&inner));
        assert_eq!(check_fps_aim_trainer_dir(&outer), Some(inner.clone()));
        assert_eq!(game_dir_from_exe_path(&exe_path), Some(inner));
    }

    #[test]
    fn test_stats_csv_tolerates_non_utf8_bytes() {
        let dir = temp_dir("stats-non-utf8");
        let csv = dir.join("NonUtf8 - Challenge - 2026.12.05-12.00.00 Stats.csv");
        let mut raw = Vec::new();
        // 含 UTF-8 BOM 与非法字节序列（0xFF 0xFE / 0x80）的场景名与靶标名
        raw.extend_from_slice("\u{FEFF}Scenario,Custom \x00".as_bytes());
        raw.pop(); // 去掉占位 \x00
        raw.extend_from_slice(&[0xFF, 0xFE, b' ', b'A', b'i', b'm', b'\n']);
        raw.extend_from_slice(
            b"Score,120.5\n\
Kills,12\n\
Hit Count,24\n\
Miss Count,6\n\
Pause Count,1\n\
Pause Duration,2.5\n\
Challenge Start,10:00:00.000\n\
Fight Time,00:00:57.500\n\
\n\
Kill #,Timestamp,Target,Weapon,Distance,Fight Time\n",
        );
        raw.extend_from_slice(b"1,10:00:05.000,Bot_");
        raw.extend_from_slice(&[0x80, 0xA0]);
        raw.extend_from_slice(b",Default,10.0,00:00:05.000\n");
        raw.extend_from_slice(b"12,10:01:02.500,Bot_Ok,Default,10.0,00:01:00.000\n");
        fs::write(&csv, &raw).unwrap();

        let mut summary = OfficialPerfSummary {
            duration_sec: 100.0,
            ..Default::default()
        };
        enrich_from_stats_csv(&csv, &mut summary).unwrap();
        assert!(summary.scenario_name.starts_with("Custom "));
        assert!((summary.official_score - 120.5).abs() < 1e-4);
        assert_eq!(summary.official_kills, 12);
        assert_eq!(summary.official_shots_hit, 24);
        assert_eq!(summary.official_shots_fired, 30);
        assert_eq!(summary.pauses, Some((1, 2.5)));
        // 墙钟 10:00:00 -> 10:01:02.5 = 62.5s，扣除 Pause Duration 2.5s = 60.0s
        assert!((summary.csv_wall_duration_sec - 60.0).abs() < 1e-6);
        assert!((summary.csv_fight_time_sec - 57.5).abs() < 1e-6);
    }

    #[test]
    fn test_pick_ring_with_opening_baseline_beats_old_aborted_stash() {
        let stash: Vec<_> = (0..20).map(|i| frame(i as f64 * 2.0, (i * 500) / 19)).collect();
        // ring 带 38 发开局盲窗基线（38 -> 6001），与官方 6001 一致
        let ring: Vec<_> = (0..50)
            .map(|i| frame(10_000.0 + i as f64 * 2.0, 38 + (i * (6001 - 38)) / 49))
            .collect();
        let pick = pick_frames_for_perf(Some((15_000.0, stash)), ring, 6001);
        assert!(!pick.used_stash, "带开局盲窗的完整 ring 应胜过旧废局 stash");
        assert_eq!(pick.frames.last().unwrap().shots_fired_total, 6001);
    }

    fn put_fixed32_field(out: &mut Vec<u8>, field_num: u32, value: f32) {
        let tag = (field_num << 3) | 5;
        out.push(tag as u8);
        out.extend_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn parse_perf_timeline_handles_slowmo_and_zero_shot_seconds() {
        let mut header = Vec::new();
        put_bytes_field(&mut header, 1, b"1wall 6targets small");
        let mut params = Vec::new();
        put_fixed32_field(&mut params, 1, 45.0);
        put_fixed32_field(&mut params, 10, 0.75);
        put_bytes_field(&mut header, 5, &params);

        let mut blob = Vec::new();
        put_bytes_field(&mut blob, 1, &header);

        // 事件 1：游戏内 0.75s（真实墙钟 1.0s）开火 2 命中 1 得分 10.0
        let mut ev1 = Vec::new();
        put_fixed32_field(&mut ev1, 1, 0.75);
        let mut p_fired = Vec::new();
        put_varint_field(&mut p_fired, 1, 2);
        put_bytes_field(&mut ev1, 2, &p_fired);
        let mut p_hit = Vec::new();
        put_varint_field(&mut p_hit, 1, 1);
        put_bytes_field(&mut ev1, 3, &p_hit);
        let mut p_score = Vec::new();
        put_fixed32_field(&mut p_score, 1, 10.0);
        put_bytes_field(&mut ev1, 7, &p_score);
        put_bytes_field(&mut blob, 2, &ev1);

        // 事件 2：游戏内 44.5s（真实墙钟 59.33s）击杀 1
        let mut ev2 = Vec::new();
        put_fixed32_field(&mut ev2, 1, 44.5);
        let mut p_kill = Vec::new();
        put_varint_field(&mut p_kill, 1, 1);
        put_bytes_field(&mut ev2, 8, &p_kill);
        put_bytes_field(&mut blob, 2, &ev2);

        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-perf-tl-").unwrap();
        let path = dir.path().join("demo.perf");
        fs::write(&path, &blob).unwrap();

        let decoded = parse_perf_protobuf_with_timeline(&path).unwrap();
        assert!((decoded.summary.duration_sec - 60.0).abs() < 1e-4);
        assert_eq!(decoded.timeline.len(), 60);
        assert!(decoded.has_timed_events);
        assert_eq!(decoded.timeline[0].shots_fired, 0);
        assert_eq!(decoded.timeline[0].accuracy_pct, None);
        assert_eq!(decoded.timeline[1].shots_fired, 2);
        assert_eq!(decoded.timeline[1].shots_hit, 1);
        assert_eq!(decoded.timeline[1].accuracy_pct, Some(50.0));
        assert!((decoded.timeline[1].score_delta - 10.0).abs() < 1e-4);
        assert_eq!(decoded.timeline[59].kills, 1);

        // 现有汇总接口保持一致
        let summary = parse_perf_protobuf(&path).unwrap();
        assert_eq!(summary.official_shots_fired, 2);
        assert_eq!(summary.official_shots_hit, 1);
        assert_eq!(summary.official_kills, 1);
    }

    #[test]
    fn parse_stats_csv_standalone_works_without_perf() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-csv-only-").unwrap();
        let path = dir.path().join("only.csv");
        fs::write(
            &path,
            "Scenario,1wall 6targets small\nScore,95.0\nKills,18\nHit Count,18\nMiss Count,2\nFight Time,60.0\n",
        )
        .unwrap();
        let summary = parse_stats_csv_standalone(&path).unwrap();
        assert!(!summary.perf_file_matched);
        assert_eq!(summary.scenario_name, "1wall 6targets small");
        assert!((summary.official_score - 95.0).abs() < 1e-4);
        assert_eq!(summary.official_shots_fired, 20);
        assert_eq!(summary.official_shots_hit, 18);
        assert_eq!(summary.official_kills, 18);
    }

    #[test]
    fn perf_summary_ignores_malformed_field4_while_timeline_reports_actual_span() {
        let mut header = Vec::new();
        put_bytes_field(&mut header, 1, b"Air Pure");
        let mut params = Vec::new();
        put_fixed32_field(&mut params, 1, 100.0);
        put_bytes_field(&mut header, 5, &params);

        let mut blob_bad_f4 = Vec::new();
        put_bytes_field(&mut blob_bad_f4, 1, &header);
        let mut ev_bad = Vec::new();
        put_fixed32_field(&mut ev_bad, 1, 58.5);
        put_bytes_field(&mut ev_bad, 4, &[0x08, 0x80]); // malformed varint in shotsMissed
        put_bytes_field(&mut blob_bad_f4, 2, &ev_bad);

        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-perf-f4-").unwrap();
        let bad_path = dir.path().join("bad_f4.perf");
        fs::write(&bad_path, &blob_bad_f4).unwrap();
        assert!(parse_perf_protobuf(&bad_path).is_ok());
        assert!(parse_perf_protobuf_with_timeline(&bad_path).is_err());

        // 预算 100s 但事件只到 58.5s：有效记录跨度应为 59s，而非 100s
        let mut blob_span = Vec::new();
        put_bytes_field(&mut blob_span, 1, &header);
        let mut ev_span = Vec::new();
        put_fixed32_field(&mut ev_span, 1, 58.5);
        let mut p_fired = Vec::new();
        put_varint_field(&mut p_fired, 1, 3);
        put_bytes_field(&mut ev_span, 2, &p_fired);
        put_bytes_field(&mut blob_span, 2, &ev_span);
        let span_path = dir.path().join("span.perf");
        fs::write(&span_path, &blob_span).unwrap();
        let decoded = parse_perf_protobuf_with_timeline(&span_path).unwrap();
        assert!((decoded.summary.duration_sec - 100.0).abs() < 1e-4);
        assert_eq!(decoded.timeline.len(), 59);
        assert!((decoded.observed_last_wall_sec - 58.5).abs() < 1e-4);
    }
}