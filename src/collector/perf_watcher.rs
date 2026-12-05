use crate::types::{OfficialPerfSummary, WorldFrameSnapshot};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static DETECTED_GAME_DIR_CACHE: OnceLock<Mutex<Option<(Instant, Option<PathBuf>)>>> =
    OnceLock::new();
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
    /// 待确认的回落：`(回落发生帧的单调时间戳 ms, 回落前累计开火数)`
    pending: Option<(f64, u32)>,
}

impl CounterDropGuard {
    /// 推进状态机：`current` 为本帧累计开火数，`prev` 为上一帧累计开火数。
    pub fn observe(&mut self, timestamp_ms: f64, current: u32, prev: u32) -> CounterDropOutcome {
        if let Some((reset_t_ms, prev_value)) = self.pending {
            if current >= prev_value {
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

        if current < prev && prev > 0 {
            self.pending = Some((timestamp_ms, prev));
            return CounterDropOutcome::Pending;
        }
        CounterDropOutcome::Idle
    }

    /// 是否存在待确认的回落（供诊断用）。
    pub fn has_pending(&self) -> bool {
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
        let counter_fired_span = span_shots(&frames);
        Self {
            queued_ticks,
            frames,
            window_start_epoch_ms,
            window_end_epoch_ms,
            counter_fired_span,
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
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let num = |range: std::ops::Range<usize>| -> Option<i64> {
        std::str::from_utf8(b.get(range)?).ok()?.parse::<i64>().ok()
    };
    if b[4] != b'-' || b[7] != b'-' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    if b[10] != b'T' && b[10] != b' ' {
        return None;
    }
    let year = num(0..4)?;
    let month = num(5..7)?;
    let day = num(8..10)?;
    let hour = num(11..13)?;
    let minute = num(14..16)?;
    let second = num(17..19)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=60).contains(&second) {
        return None;
    }

    // 小数秒：`YYYY-MM-DDTHH:MM:SS.fff`，只取毫秒精度
    let mut milli = 0i64;
    let mut idx = 19usize;
    if b.get(idx) == Some(&b'.') {
        idx += 1;
        let start = idx;
        while idx < b.len() && b[idx].is_ascii_digit() {
            idx += 1;
        }
        let digits = &s[start..idx];
        if digits.is_empty() {
            return None;
        }
        // 取前 3 位并对齐到毫秒
        let mut scale = 100i64;
        for ch in digits.chars().take(3) {
            milli += (ch as u8 - b'0') as i64 * scale;
            scale /= 10;
        }
    }
    // 时区后缀：仅接受 `Z`（UTC）或 `+00:00` / `-00:00`，其余时区直接拒绝，
    // 避免把本地时间误当 UTC 造成帧窗偏移。
    match b.get(idx) {
        None => {}
        Some(&b'Z') | Some(&b'z') => {}
        Some(c) if c.is_ascii_whitespace() => {}
        Some(&b'+') | Some(&b'-') => {
            let compact: String = s[idx + 1..]
                .chars()
                .filter(|c| c.is_ascii_digit())
                .collect();
            if compact != "0000" && compact != "00" {
                return None;
            }
        }
        _ => return None,
    }

    // civil-from-days（Howard Hinnant）：以 1970-01-01 为原点
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;

    let secs = days * 86_400 + hour * 3_600 + minute * 60 + second;
    if secs < 0 {
        return None;
    }
    Some(secs as u64 * 1_000 + milli as u64)
}

/// 从官方汇总推算该回合的结束时刻（Unix epoch 毫秒）。
///
/// 契约：`timestamp_utc` 为回合**开始**时刻，因此结束时刻 = 开始 + `duration_sec`。
/// 解析失败或时长非法时返回 `None`，由调用方退化为「当前墙钟」锚点。
pub fn perf_end_epoch_ms(perf: &OfficialPerfSummary) -> Option<u64> {
    let start = parse_iso8601_epoch_ms(&perf.timestamp_utc)?;
    let dur_ms = if perf.duration_sec.is_finite() && perf.duration_sec > 0.0 {
        (perf.duration_sec * 1000.0) as u64
    } else {
        0
    };
    Some(start.saturating_add(dur_ms))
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

/// 为到达的 `.perf` 选择对应回合的候选索引（纯函数，便于单元测试）。
///
/// 决策顺序：
/// 1. **时间邻近集合**：帧窗 `[start, end]` 与 `.perf` 结束时刻相差不超过 `PERF_WINDOW_TOLERANCE_MS`
///    （缺少时间锚点时退化为「最近 `PERF_ANCHOR_FALLBACK_MS` 内结束」）；
/// 2. 邻近集合内按 **开火数亲和度** `|counter_fired_span − 官方开火数|` 择优，并列取帧窗更晚者；
/// 3. 邻近集合为空（锚点缺失或全部远离）时，退化为**全候选**按亲和度择优，并列取更晚者；
/// 4. 候选为空返回 `None`。
///
/// 该顺序保证：废局孤儿 stash 的跨度与官方相差极大，绝不会被优先选中；
/// 而同一场景连续多局跨度接近时，由「时间邻近 + 取更晚者」保证取到刚结束的那一局。
pub fn select_round_index_for_perf(
    candidates: &[CompletedRoundFrames],
    official_shots_fired: u32,
    perf_end_epoch_ms: Option<u64>,
    now_epoch_ms: u64,
) -> Option<usize> {
    if candidates.is_empty() {
        return None;
    }

    let is_near = |c: &CompletedRoundFrames| -> bool {
        match perf_end_epoch_ms {
            Some(p) => {
                c.window_start_epoch_ms <= p.saturating_add(PERF_WINDOW_TOLERANCE_MS)
                    && c.window_end_epoch_ms.saturating_add(PERF_WINDOW_TOLERANCE_MS) >= p
            }
            None => c.age_ms(now_epoch_ms) <= PERF_ANCHOR_FALLBACK_MS,
        }
    };

    let mut best: Option<(usize, u32, u64)> = None;
    let consider = |i: usize, c: &CompletedRoundFrames, best: &mut Option<(usize, u32, u64)>| {
        let diff = c.counter_fired_span.abs_diff(official_shots_fired);
        let better = match *best {
            None => true,
            // 亲和度更小者胜；并列时取帧窗更晚者（刚结束的回合）
            Some((_, bd, b_end)) => diff < bd || (diff == bd && c.window_end_epoch_ms > b_end),
        };
        if better {
            *best = Some((i, diff, c.window_end_epoch_ms));
        }
    };

    for (i, c) in candidates.iter().enumerate() {
        if is_near(c) {
            consider(i, c, &mut best);
        }
    }
    if best.is_none() {
        for (i, c) in candidates.iter().enumerate() {
            consider(i, c, &mut best);
        }
    }
    best.map(|(i, _, _)| i)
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
        let wait = self.csv_grace.min(COMPANION_CSV_GRACE);
        while let Some(mut pending) = self.pending_perfs.pop_front() {
            // enrich_from_stats_csv 可能部分修改字段后才报错，必须先在副本上尝试，保持原 summary 完整
            let mut enriched = pending.summary.clone();
            if enrich_from_stats_csv(&pending.csv_path, &mut enriched).is_ok() {
                pending.summary = enriched;
            } else if now.saturating_duration_since(pending.first_seen) < wait {
                self.pending_perfs.push_front(pending);
                break;
            }
            self.pending_csvs.remove(&pending.csv_path);
            self.known_csvs.insert(pending.csv_path);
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
                let start_ms = end_ms.saturating_sub((summary.duration_sec * 1000.0) as u64);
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
    if frames.len() < 2 {
        return 0;
    }
    frames[frames.len() - 1]
        .shots_fired_total
        .saturating_sub(frames[0].shots_fired_total)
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
    let ring_span = span_shots(&ring);

    if let Some((_age_ms, st)) = stash {
        let st_span = span_shots(&st);

        // 1) 尝试连续合并
        if !st.is_empty() && !ring.is_empty() {
            let a = &st[st.len() - 1];
            let b = &ring[0];
            let gap_ms = b.timestamp_ms - a.timestamp_ms;
            if gap_ms > 0.0
                && gap_ms <= MERGE_MAX_GAP_MS
                && b.shots_fired_total >= a.shots_fired_total
            {
                let merged_span = ring[ring.len() - 1]
                    .shots_fired_total
                    .saturating_sub(st[0].shots_fired_total);
                if merged_span.abs_diff(official_fired) <= SHOT_TOLERANCE {
                    let mut frames = st;
                    frames.extend(ring);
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

        // 2) ring 精确匹配官方
        if !ring.is_empty() && ring_span.abs_diff(official_fired) <= SHOT_TOLERANCE {
            return ReconcilePick {
                frames: ring,
                ring_leftover: Vec::new(),
                reason: "ring 与官方开火数匹配（stash 回填队列）",
                used_stash: false,
                unused_stash: Some(st),
            };
        }

        // 3) stash 更接近官方（或 ring 为空）
        let st_diff = st_span.abs_diff(official_fired);
        let rg_diff = ring_span.abs_diff(official_fired);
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

/// Native wire-format Protobuf parser for KovaaK's `*.perf` (`performance.proto` v1).
pub fn parse_perf_protobuf(path: &Path) -> Result<OfficialPerfSummary, String> {
    use std::io::Read;
    let mut blob = Vec::new();
    open_finished_score(path)
        .and_then(|mut f| f.read_to_end(&mut blob))
        .map_err(|e| e.to_string())?;
    let top_fields = parse_pb_fields(&blob)?;

    let mut summary = OfficialPerfSummary {
        pauses: None,
        perf_file_matched: true,
        duration_sec: 60.0,
        ..Default::default()
    };

    for (fn_num, wire_type, val) in top_fields {
        if fn_num == 1 && wire_type == 2 {
            // Header message
            if let PbValue::Bytes(hbytes) = val {
                if let Ok(hfields) = parse_pb_fields(hbytes) {
                    for (hfn, hwt, hval) in hfields {
                        match (hfn, hwt, hval) {
                            (1, 2, PbValue::Bytes(b)) => {
                                summary.scenario_name = String::from_utf8_lossy(b).into_owned();
                            }
                            (2, 2, PbValue::Bytes(b)) => {
                                summary.scenario_hash = String::from_utf8_lossy(b).into_owned();
                            }
                            (3, 0, PbValue::Varint(ts)) => {
                                // 契约修复（瓶颈 3）：毫秒时间戳统一转为 ISO-8601 UTC 字符串
                                summary.timestamp_utc = format_epoch_ms_iso8601(ts);
                            }
                            (5, 2, PbValue::Bytes(pbytes)) => {
                                if let Ok(pfields) = parse_pb_fields(pbytes) {
                                    for (pfn, pwt, pval) in pfields {
                                        if pfn == 1 && pwt == 5 {
                                            if let PbValue::Fixed32(f) = pval {
                                                summary.duration_sec = f as f64;
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        } else if fn_num == 2 && wire_type == 2 {
            // Event message
            if let PbValue::Bytes(ebytes) = val {
                if let Ok(efields) = parse_pb_fields(ebytes) {
                    for (efn, ewt, eval) in efields {
                        if ewt == 2 {
                            if let PbValue::Bytes(sub) = eval {
                                if let Ok(sfields) = parse_pb_fields(sub) {
                                    if let Some((_, _, sval)) = sfields.first() {
                                        match efn {
                                            2 => {
                                                if let PbValue::Varint(v) = sval {
                                                    summary.official_shots_fired += *v as u32;
                                                }
                                            }
                                            3 => {
                                                if let PbValue::Varint(v) = sval {
                                                    summary.official_shots_hit += *v as u32;
                                                }
                                            }
                                            7 => match sval {
                                                PbValue::Fixed32(f) => summary.official_score += *f,
                                                PbValue::Varint(v) => {
                                                    summary.official_score += *v as f32
                                                }
                                                _ => {}
                                            },
                                            8 => {
                                                if let PbValue::Varint(v) = sval {
                                                    summary.official_kills += *v as u32;
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if summary.scenario_name.is_empty() {
        return Err("Incomplete performance header".into());
    }
    if summary.timestamp_utc.is_empty() {
        let now_ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        summary.timestamp_utc = format_epoch_ms_iso8601(now_ms);
    }

    Ok(summary)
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
    Some(h * 3600.0 + m * 60.0 + s)
}

/// Fight Time 在不同游戏版本里可能是 `HH:MM:SS.mmm`，也可能直接是秒数
/// （实机 Air Pure Stats.csv 为 `69.773003`）。
fn parse_duration_seconds(raw: &str) -> Option<f64> {
    parse_hms_to_sec_of_day(raw).or_else(|| {
        let v: f64 = raw.trim().parse().ok()?;
        (v.is_finite() && v >= 0.0 && v < 86_400.0).then_some(v)
    })
}

/// 解析 `Stats.csv` 并回填官方计数、暂停记录与实测时长。
fn enrich_from_stats_csv(path: &Path, summary: &mut OfficialPerfSummary) -> Result<(), String> {
    use std::io::Read;
    // 保留 open_finished_score 的 FILE_SHARE_READ 共享锁语义，避免读取游戏尚未写完的半成品 CSV；
    // 先读原始字节再做容错解码，防止本地化场景名中的非 UTF-8 字节触发 InvalidData 导致整局统计被拒收。
    let mut raw_bytes = Vec::new();
    open_finished_score(path)
        .and_then(|mut f| f.read_to_end(&mut raw_bytes))
        .map_err(|e| e.to_string())?;
    let decoded = String::from_utf8_lossy(&raw_bytes);
    let text = decoded.strip_prefix('\u{FEFF}').unwrap_or(&decoded);
    let mut pause_count = None;
    let mut pause_duration = None;
    let mut score_seen = false;
    let mut hit_count = None;
    let mut miss_count = None;
    let mut weapon_shots = 0u32;
    let mut weapon_hits = 0u32;
    let mut in_weapon_table = false;
    let mut in_kill_table = false;
    let mut challenge_start_sec: Option<f64> = None;
    let mut first_kill_sec: Option<f64> = None;
    let mut last_kill_sec: Option<f64> = None;
    let mut fight_time_sec: Option<f64> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            in_weapon_table = false;
            in_kill_table = false;
            continue;
        }
        if line.starts_with("Kill #,") {
            in_kill_table = true;
            in_weapon_table = false;
            continue;
        }
        if line.starts_with("Weapon,") {
            in_weapon_table = true;
            in_kill_table = false;
            continue;
        }
        if in_kill_table {
            // 击杀表每行：`序号,HH:MM:SS.mmm,...`；只取前两列的首末击杀时间。
            let parts: Vec<&str> = line.split(',').collect();
            if parts.len() >= 2 {
                if let Some(t) = parse_hms_to_sec_of_day(parts[1]) {
                    if first_kill_sec.is_none() {
                        first_kill_sec = Some(t);
                    }
                    last_kill_sec = Some(t);
                }
            }
            continue;
        }
        if in_weapon_table {
            let parts: Vec<&str> = line.split(',').collect();
            if parts.len() >= 3 && !parts[0].is_empty() {
                weapon_shots += parts[1].trim().parse::<f32>().unwrap_or(0.0) as u32;
                weapon_hits += parts[2].trim().parse::<f32>().unwrap_or(0.0) as u32;
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(',') {
            let key = k.trim().trim_end_matches(':');
            let val = v.trim();
            match key {
                "Scenario" if summary.scenario_name.is_empty() => {
                    summary.scenario_name = val.to_string();
                }
                "Pause Count" => pause_count = val.parse::<usize>().ok(),
                "Pause Duration" => pause_duration = val.parse::<f64>().ok(),
                "Score" => {
                    if let Ok(sc) = val.parse::<f32>() {
                        score_seen = true;
                        summary.official_score = sc;
                    }
                }
                "Kills" => {
                    if let Ok(kl) = val.parse::<f32>() {
                        summary.official_kills = kl as u32;
                    }
                }
                "Hit Count" => {
                    if let Ok(hc) = val.parse::<f32>() {
                        hit_count = Some(hc as u32);
                    }
                }
                "Miss Count" => {
                    if let Ok(mc) = val.parse::<f32>() {
                        miss_count = Some(mc as u32);
                    }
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
    if !score_seen || summary.scenario_name.is_empty() {
        return Err("Incomplete stats summary".into());
    }
    if let (Some(hits), Some(misses)) = (hit_count, miss_count) {
        summary.official_shots_hit = hits;
        summary.official_shots_fired = hits.saturating_add(misses);
    } else if !summary.perf_file_matched && weapon_shots == 0 {
        return Err("Incomplete stats counters".into());
    } else if summary.official_shots_fired == 0 && weapon_shots > 0 {
        summary.official_shots_fired = weapon_shots;
        summary.official_shots_hit = weapon_hits;
    }

    // Stats.csv 的实际回合时长：
    // 1) 优先 `Challenge Start → 末次击杀`（与回放/导出帧窗同一物理回合口径）；
    // 2) 没有击杀表时回退 `Fight Time`（至少覆盖 0 杀跟靶局）；
    // 3) 仅在实测值可信（>5s）且与 `.perf` 偏差 >5s 时改写，避免旧格式误伤。
    summary.csv_fight_time_sec = fight_time_sec.unwrap_or(0.0);
    // 暂停时长必须是有限正数才参与扣减；`Pause Count = 0` 时 `Pause Duration` 可能缺失或为 0。
    let paused_sec = pause_duration
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(0.0);
    let wall_duration = match (challenge_start_sec, last_kill_sec) {
        (Some(start), Some(last)) => {
            let mut span = last - start;
            if span < 0.0 {
                // 跨午夜：末杀时间小于挑战开始时间，按次日累计。
                span += 86_400.0;
            }
            // `Challenge Start` 与末杀时间戳都是系统墙钟时刻，当局中存在暂停时，
            // 该跨度包含整段暂停时间；扣减后才是与帧序列折叠口径一致的有效回合时长。
            if span > paused_sec + 1.0 {
                span -= paused_sec;
            }
            if span > 0.0 {
                Some(span)
            } else {
                None
            }
        }
        _ => None,
    };
    summary.csv_wall_duration_sec = wall_duration.unwrap_or(0.0);

    let actual = wall_duration
        .filter(|v| v.is_finite() && *v > 5.0)
        .or(fight_time_sec.filter(|v| v.is_finite() && *v > 5.0));
    if let Some(actual) = actual {
        let old = summary.duration_sec;
        if (old - actual).abs() > 5.0 {
            summary.scenario_budget_sec = if old > actual + 5.0 { old } else { 0.0 };
            summary.duration_sec = actual;
        }
    }

    Ok(())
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
                let end = i + (len as usize);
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
mod tests {
    use super::*;

    // ---- 测试辅助：临时目录与 protobuf 编码 ----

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
    fn build_perf_bytes(scenario: &str, hash: &str, ts_ms: u64, duration: f32, fired: u64, hit: u64, score: f32, kills: u64) -> Vec<u8> {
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

    fn write_perf(dir: &Path, stem: &str, ts_ms: u64, fired: u64, hit: u64) -> PathBuf {
        let p = dir.join(format!("{} Performance.perf", stem));
        let bytes = build_perf_bytes("1wall 6targets small", "7378a811", ts_ms, 60.0, fired, hit, 896.0952, hit);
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

    // ---- ISO-8601 时间戳换算 ----

    #[test]
    fn test_iso8601_known_anchors() {
        assert_eq!(format_epoch_ms_iso8601(0), "1970-01-01T00:00:00Z");
        // 实机问题会话 1795373050.json 的 perf 头时间戳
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
}