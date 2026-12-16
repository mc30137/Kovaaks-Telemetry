//! GitHub Release 检查更新与安全一键自更新引擎（`src/gui/updater.rs`）。
//!
//! 设计原则：
//! 1. 复用 Windows 内置的 `curl.exe`、`tar.exe` 与 `powershell.exe` 保持兼容，并通过 `sha2` 对
//!    GitHub Release API 返回的官方 SHA-256 摘要逐一核验下载附件。
//! 2. 检查更新走 `releases/latest` 302 与 `expanded_assets` 避免匿名 API 限流；安装前再请求
//!    对应标签的 Release API 读取官方摘要，缺失或摘要不符时中止更新。
//! 3. 将下载包写入独立临时目录，校验摘要与 PE `MZ` 头并保存新 EXE 的 SHA-256 与标签后，
//!    由隐藏 PowerShell 原子替换并重启，**绝不触碰** `output/`、`telemetry_settings.json` 或 `AI Coach/`。

#![allow(float_literal_f32_fallback)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use eframe::egui;

use crate::gui::i18n::{tr, UiLang};
use crate::gui::settings::{save_app_settings, AppSettings};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// GitHub 开源仓库所有者
pub const GITHUB_REPO_OWNER: &str = "mc30137";
/// GitHub 开源仓库名称
pub const GITHUB_REPO_NAME: &str = "Kovaaks-Telemetry";
/// GitHub 最新 Release 跳转地址（用于无 API 限流探测最新 Tag）
pub const RELEASES_LATEST_URL: &str =
    "https://github.com/mc30137/Kovaaks-Telemetry/releases/latest";
/// GitHub Releases 列表页（供浏览器兜底打开）
pub const RELEASES_PAGE_URL: &str = "https://github.com/mc30137/Kovaaks-Telemetry/releases";

/// 当前二进制编译期版本号（附带 `v` 前缀，例如 `"v1.0.0"`）
pub fn current_pkg_version_tag() -> String {
    format!("v{}", env!("CARGO_PKG_VERSION"))
}

/// Release 页面中的单个可下载附件描述
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAssetInfo {
    pub name: String,
    pub download_url: String,
}

/// 用户选中的发布附件及其来源版本，下载时作为一组传递。
pub(crate) struct UpdateDownload {
    pub remote_tag: String,
    pub asset_name: String,
    pub download_url: String,
    pub is_zip: bool,
}

/// GitHub 最新版本检查或更新执行的当前状态
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateStatus {
    /// 尚未检查
    #[default]
    Idle,
    /// 正在后台检查最新版本
    Checking,
    /// 当前已是最新版本
    UpToDate {
        local_tag: String,
        remote_tag: String,
    },
    /// 发现更高版本（可直接一键下载并自动更新）
    UpdateAvailable {
        local_tag: String,
        remote_tag: String,
        asset_name: String,
        download_url: String,
        size_bytes: Option<u64>,
        is_zip: bool,
    },
    /// 远端存在版本标签但语义版本号低于当前构建（例如本地预览版 `v1.0.0` vs 远端 `v0.1.3`）
    RemoteOlderNote {
        local_tag: String,
        remote_tag: String,
        asset_name: String,
        download_url: String,
        size_bytes: Option<u64>,
        is_zip: bool,
    },
    /// 正在下载并准备替换可执行文件
    Downloading {
        remote_tag: String,
        asset_name: String,
    },
    /// 更新包已校验；GUI 能安全退出时才启动后台替换脚本
    ReadyToRestart { remote_tag: String },
    /// 检查或下载失败（附带可读提示与浏览器兜底链接）
    Error(String),
}


#[derive(Debug, Default)]
struct UpdaterSharedState {
    status: UpdateStatus,
    pending: Option<PendingSwap>,
}

struct PendingSwap {
    staging: crate::temp_util::StagingTempDir,
    script: String,
    tag: String,
    sha256: String,
    size: u64,
}

impl std::fmt::Debug for PendingSwap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingSwap").field("tag", &self.tag).finish_non_exhaustive()
    }
}

impl PendingSwap {
    fn schedule(
        self,
        data_root: &Path,
        settings: &mut AppSettings,
        launch: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<(), String> {
        // Only update installation metadata, never a snapshot taken before the download.
        let mut candidate = settings.clone();
        candidate.installed_release_tag = self.tag;
        candidate.installed_exe_sha256 = self.sha256;
        candidate.installed_exe_size = self.size;
        save_app_settings(data_root, &candidate)?;
        if let Err(err) = launch(&self.script) {
            save_app_settings(data_root, settings)
                .map_err(|restore| format!("{err}; {restore}"))?;
            return Err(err);
        }
        *settings = candidate;
        // The child takes ownership only after a successful spawn.
        let _ = self.staging.keep();
        Ok(())
    }
}

/// 异步更新控制器，挂载在 `KovaaksCoachApp` 上驱动 UI 与后台线程交互
#[derive(Debug, Clone, Default)]
pub struct AppUpdater {
    shared: Arc<Mutex<UpdaterSharedState>>,
}

impl AppUpdater {
    /// 读取当前更新状态快照（零阻塞 GUI 渲染）
    pub fn status_snapshot(&self) -> UpdateStatus {
        self.shared
            .lock()
            .map(|g| g.status.clone())
            .unwrap_or(UpdateStatus::Idle)
    }

    /// 是否正在执行网络检查或下载（用于禁用重复点击）
    pub fn is_busy(&self) -> bool {
        matches!(
            self.status_snapshot(),
            UpdateStatus::Checking | UpdateStatus::Downloading { .. } | UpdateStatus::ReadyToRestart { .. }
        )
    }

    /// Called only from the interactive GUI, after tray and in-game early returns.
    /// This keeps the replacement process's deadline out of the download wait.
    pub fn schedule_pending_restart(&self, data_root: &Path, settings: &mut AppSettings) -> bool {
        let pending = self.shared.lock().ok().and_then(|mut g| g.pending.take());
        let Some(pending) = pending else { return false };
        match pending.schedule(data_root, settings, launch_swap) {
            Ok(()) => true,
            Err(err) => {
                if let Ok(mut g) = self.shared.lock() {
                    g.status = UpdateStatus::Error(err);
                }
                false
            }
        }
    }

    /// 异步检查 GitHub 最新 Release
    pub fn start_check(&self, ctx: egui::Context, settings: &AppSettings, lang: UiLang) {
        if self.is_busy() {
            return;
        }
        if let Ok(mut g) = self.shared.lock() {
            g.status = UpdateStatus::Checking;
        }
        let shared = self.shared.clone();
        let settings_clone = settings.clone();

        thread::Builder::new()
            .name("github-update-check".to_string())
            .spawn(move || {
                let next_status = match perform_check(&settings_clone, lang) {
                    Ok(st) => st,
                    Err(e) => UpdateStatus::Error(e),
                };
                if let Ok(mut g) = shared.lock() {
                    g.status = next_status;
                }
                ctx.request_repaint();
            })
            .ok();
    }

    /// 异步下载指定 Release 资产、校验并启动一键自更新与重启
    pub fn start_one_click_update(
        &self,
        ctx: egui::Context,
        download: UpdateDownload,
        lang: UiLang,
    ) {
        let UpdateDownload {
            remote_tag,
            asset_name,
            download_url,
            is_zip,
        } = download;
        if self.is_busy() {
            return;
        }
        if let Ok(mut g) = self.shared.lock() {
            g.status = UpdateStatus::Downloading {
                remote_tag: remote_tag.clone(),
                asset_name: asset_name.clone(),
            };
        }
        let shared = self.shared.clone();

        thread::Builder::new()
            .name("github-one-click-updater".to_string())
            .spawn(move || {
                match prepare_download(
                    &remote_tag,
                    &asset_name,
                    &download_url,
                    is_zip,
                    lang,
                ) {
                    Ok(swap) => {
                        if let Ok(mut g) = shared.lock() {
                            g.pending = Some(swap);
                            g.status = UpdateStatus::ReadyToRestart { remote_tag };
                        }
                    }
                    Err(err) => {
                        if let Ok(mut g) = shared.lock() {
                            g.status = UpdateStatus::Error(err);
                        }
                    }
                }
                ctx.request_repaint();
            })
            .ok();
    }
}

/// 在系统默认浏览器中打开 GitHub Releases 页面（供网络异常时的手动兜底）
pub fn open_releases_page_in_browser() -> Result<(), String> {
    #[cfg(windows)]
    {
        Command::new("cmd.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["/C", "start", "", RELEASES_PAGE_URL])
            .spawn()
            .map_err(|e| format!("无法打开浏览器 ({}): {}", RELEASES_PAGE_URL, e))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err(format!("请手动访问: {}", RELEASES_PAGE_URL))
    }
}

/// 将标签（如 `"v1.0.2"` 或 `"1.2.3-beta"`）解析为 `(major, minor, patch)`
pub fn parse_semver_tag(tag: &str) -> Option<(u64, u64, u64)> {
    let trimmed = tag.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?.trim();
    if core.is_empty() {
        return None;
    }
    let parts: Vec<&str> = core.split('.').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let major = parts.first()?.parse::<u64>().ok()?;
    let minor = parts
        .get(1)
        .map(|s| s.parse::<u64>())
        .transpose()
        .ok()?
        .unwrap_or(0);
    let patch = parts
        .get(2)
        .map(|s| s.parse::<u64>())
        .transpose()
        .ok()?
        .unwrap_or(0);
    Some((major, minor, patch))
}

/// 从 `curl.exe -sSI https://github.com/.../releases/latest` 的响应头中解析重定向目标 Tag
pub fn extract_location_tag_from_headers(headers: &str) -> Option<String> {
    for line in headers.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(idx) = lower.find("location:") {
            let url = line[idx + "location:".len()..].trim();
            if let Some(tag_pos) = url.find("/releases/tag/") {
                let raw_tag = &url[tag_pos + "/releases/tag/".len()..];
                let clean = raw_tag
                    .split(['?', '#', '/'])
                    .next()
                    .unwrap_or("")
                    .trim();
                if !clean.is_empty() {
                    return Some(clean.to_string());
                }
            }
        }
    }
    None
}

/// 从 `curl.exe -sSIL` 的多段响应头中提取最后一个 `Content-Length` 字节数
pub fn parse_content_length_from_headers(headers: &str) -> Option<u64> {
    let mut last_len: Option<u64> = None;
    for line in headers.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("content-length:") {
            if let Ok(n) = rest.trim().parse::<u64>() {
                if n > 0 {
                    last_len = Some(n);
                }
            }
        }
    }
    last_len
}

/// 从 GitHub `releases/expanded_assets/<tag>` HTML 片段中提取上传的 Release 附件列表
pub fn extract_release_assets_from_html(html: &str) -> Vec<ReleaseAssetInfo> {
    let needle = format!(
        "/{}/{}/releases/download/",
        GITHUB_REPO_OWNER, GITHUB_REPO_NAME
    )
    .to_ascii_lowercase();
    let html_lower = html.to_ascii_lowercase();

    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut search_from = 0usize;

    while let Some(pos) = html_lower[search_from..].find(&needle) {
        let abs_start = search_from + pos;
        let rest = &html[abs_start..];
        let end_rel = rest
            .find(['"', '\'', ' ', '<', '>'])
            .unwrap_or(rest.len());
        let rel_path = &rest[..end_rel];
        let clean_path = rel_path.split(['?', '#']).next().unwrap_or(rel_path);
        let file_name = clean_path.rsplit('/').next().unwrap_or("").trim();

        if !file_name.is_empty() && seen.insert(clean_path.to_string()) {
            out.push(ReleaseAssetInfo {
                name: file_name.to_string(),
                download_url: format!("https://github.com{}", clean_path),
            });
        }
        search_from = abs_start + end_rel.max(needle.len());
    }
    out
}

/// 优先选择一键分发 ZIP 包（含主程序与诊断工具），其次选择独立的 `.exe` 安装文件
pub fn select_preferred_release_asset(
    assets: &[ReleaseAssetInfo],
) -> Option<(ReleaseAssetInfo, bool)> {
    // 1. 最优先：文件名包含 kovaaks-telemetry 的 .zip
    if let Some(a) = assets.iter().find(|a| {
        let l = a.name.to_ascii_lowercase();
        l.ends_with(".zip") && l.contains("kovaaks") && !l.contains("source")
    }) {
        return Some((a.clone(), true));
    }
    // 2. 任意 .zip
    if let Some(a) = assets
        .iter()
        .find(|a| a.name.to_ascii_lowercase().ends_with(".zip"))
    {
        return Some((a.clone(), true));
    }
    // 3. 主程序 .exe
    if let Some(a) = assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("kovaaks-telemetry.exe"))
    {
        return Some((a.clone(), false));
    }
    // 4. 任意包含 kovaaks 的 .exe
    if let Some(a) = assets.iter().find(|a| {
        let l = a.name.to_ascii_lowercase();
        l.ends_with(".exe") && l.contains("kovaaks")
    }) {
        return Some((a.clone(), false));
    }
    None
}

/// 校验持久化保存的 `installed_release_tag` 是否与当前运行的 `.exe` SHA-256 摘要一致。
///
/// 防止用户手动替换、重新编译新版或存在等长 EXE 时，配置中残留的旧版 `installed_release_tag` 误覆盖展示或升级判定。
pub fn valid_installed_release_tag<'a>(
    installed_tag: &'a str,
    installed_exe_sha256: &str,
    local_exe_sha256: Option<&str>,
) -> Option<&'a str> {
    let trimmed = installed_tag.trim();
    let expected = installed_exe_sha256.trim();
    if !trimmed.is_empty()
        && !expected.is_empty()
        && local_exe_sha256.is_some_and(|local| local.eq_ignore_ascii_case(expected))
    {
        Some(trimmed)
    } else {
        None
    }
}

/// 进程级缓存当前运行 `.exe` 的 SHA-256 摘要（避免每帧 UI 渲染重复读盘哈希）
pub fn current_exe_sha256() -> Option<String> {
    static LOCAL_SHA256: OnceLock<Option<String>> = OnceLock::new();
    LOCAL_SHA256
        .get_or_init(|| {
            let path = std::env::current_exe().ok()?;
            let mut file = fs::File::open(path).ok()?;
            file_digest(&mut file).ok()
        })
        .clone()
}

/// 获取当前进程用于前端展示的有效版本号（仅在 `.exe` SHA-256 精确匹配时采信 `installed_release_tag`，否则回退编译期版本号）
pub fn effective_local_version_tag(settings: &AppSettings) -> String {
    let local_sha = current_exe_sha256();
    valid_installed_release_tag(
        &settings.installed_release_tag,
        &settings.installed_exe_sha256,
        local_sha.as_deref(),
    )
    .map(str::to_string)
    .unwrap_or_else(current_pkg_version_tag)
}

/// 计算有效本地版本标签与更新状态（纯逻辑，便于单元测试覆盖所有分支）
pub fn evaluate_release_status(
    pkg_tag: &str,
    installed_tag: &str,
    installed_digest_matches: bool,
    remote_tag: &str,
    preferred_asset: &ReleaseAssetInfo,
    is_zip: bool,
    asset_size_bytes: Option<u64>,
) -> UpdateStatus {
    let trimmed_inst = installed_tag.trim();
    let effective_local = if !trimmed_inst.is_empty() && installed_digest_matches {
        trimmed_inst.to_string()
    } else {
        pkg_tag.to_string()
    };

    if remote_tag.eq_ignore_ascii_case(&effective_local) {
        return UpdateStatus::UpToDate {
            local_tag: effective_local,
            remote_tag: remote_tag.to_string(),
        };
    }

    if let (Some(rem_v), Some(loc_v)) = (
        parse_semver_tag(remote_tag),
        parse_semver_tag(&effective_local),
    ) {
        if rem_v > loc_v {
            return UpdateStatus::UpdateAvailable {
                local_tag: effective_local,
                remote_tag: remote_tag.to_string(),
                asset_name: preferred_asset.name.clone(),
                download_url: preferred_asset.download_url.clone(),
                size_bytes: asset_size_bytes,
                is_zip,
            };
        }
        return UpdateStatus::RemoteOlderNote {
            local_tag: effective_local,
            remote_tag: remote_tag.to_string(),
            asset_name: preferred_asset.name.clone(),
            download_url: preferred_asset.download_url.clone(),
            size_bytes: asset_size_bytes,
            is_zip,
        };
    }

    UpdateStatus::UpdateAvailable {
        local_tag: effective_local,
        remote_tag: remote_tag.to_string(),
        asset_name: preferred_asset.name.clone(),
        download_url: preferred_asset.download_url.clone(),
        size_bytes: asset_size_bytes,
        is_zip,
    }
}

fn find_curl_exe() -> &'static str {
    if Path::new(r"C:\Windows\System32\curl.exe").is_file() {
        r"C:\Windows\System32\curl.exe"
    } else {
        "curl.exe"
    }
}

fn run_hidden_command(program: &str, args: &[&str]) -> Result<std::process::Output, String> {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.args(args);
    cmd.output()
        .map_err(|e| format!("无法执行 {} ({})", program, e))
}

fn perform_check(settings: &AppSettings, lang: UiLang) -> Result<UpdateStatus, String> {
    let curl = find_curl_exe();

    // 1. 探测 github.com/.../releases/latest 的 302 Location（免受 API 限流）
    let head_out = run_hidden_command(
        curl,
        &[
            "-sSI",
            "--connect-timeout",
            "8",
            "--max-time",
            "15",
            "-H",
            "User-Agent: Kovaaks-Telemetry-Updater",
            RELEASES_LATEST_URL,
        ],
    )?;

    let headers_str = String::from_utf8_lossy(&head_out.stdout);
    let remote_tag = extract_location_tag_from_headers(&headers_str).ok_or_else(|| {
        let stderr = String::from_utf8_lossy(&head_out.stderr);
        let msg = tr(
            lang,
            "未能获取 GitHub 最新版本信息（请检查网络连接或代理设置，也可点击下方按钮在浏览器查看）",
            "Failed to fetch latest GitHub Release tag (check network/proxy or open in browser)",
        );
        if stderr.trim().is_empty() {
            msg.to_string()
        } else {
            format!("{} [{}]", msg, stderr.trim())
        }
    })?;

    // 2. 获取 expanded_assets HTML 解析实际可下载附件列表
    let expanded_url = format!(
        "https://github.com/{}/{}/releases/expanded_assets/{}",
        GITHUB_REPO_OWNER, GITHUB_REPO_NAME, remote_tag
    );
    let assets_out = run_hidden_command(
        curl,
        &[
            "-fsSL",
            "--connect-timeout",
            "8",
            "--max-time",
            "15",
            "-H",
            "User-Agent: Mozilla/5.0",
            &expanded_url,
        ],
    )?;
    if !assets_out.status.success() {
        return Err(tr(
            lang,
            "无法解析该版本的下载附件列表，请点击下方按钮前往 Releases 页面下载。",
            "Unable to parse release assets; please open the Releases page in browser.",
        )
        .to_string());
    }
    let html = String::from_utf8_lossy(&assets_out.stdout);
    let assets = extract_release_assets_from_html(&html);
    let (preferred, is_zip) = select_preferred_release_asset(&assets).ok_or_else(|| {
        format!(
            "{} ({})",
            tr(
                lang,
                "最新 Release 中未找到可更新的 .zip 或 .exe 文件",
                "No .zip or .exe asset found in latest Release",
            ),
            remote_tag
        )
    })?;

    // 3. 仅用于显示所选附件的下载大小（不以文件大小替代版本身份）
    let probe_head = |url: &str| -> Option<u64> {
        let out = run_hidden_command(
            curl,
            &[
                "-sSIL",
                "--connect-timeout",
                "6",
                "--max-time",
                "12",
                "-H",
                "User-Agent: Mozilla/5.0",
                url,
            ],
        )
        .ok()?;
        if !out.status.success() {
            return None;
        }
        parse_content_length_from_headers(&String::from_utf8_lossy(&out.stdout))
    };

    let asset_size_bytes = probe_head(&preferred.download_url);
    let local_sha = current_exe_sha256();
    let installed_digest_matches = valid_installed_release_tag(
        &settings.installed_release_tag,
        &settings.installed_exe_sha256,
        local_sha.as_deref(),
    )
    .is_some();

    Ok(evaluate_release_status(
        &current_pkg_version_tag(),
        &settings.installed_release_tag,
        installed_digest_matches,
        &remote_tag,
        &preferred,
        is_zip,
        asset_size_bytes,
    ))
}

fn find_file_recursive_ci(dir: &Path, target_name: &str) -> Option<PathBuf> {
    let rd = fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_file() {
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if name.eq_ignore_ascii_case(target_name) {
                    return Some(p);
                }
            }
        } else if p.is_dir() {
            subdirs.push(p);
        }
    }
    for sub in subdirs {
        if let Some(found) = find_file_recursive_ci(&sub, target_name) {
            return Some(found);
        }
    }
    None
}

/// 校验下载的 `.exe` 是否具有有效 PE `MZ` 魔数且体积不低于 1 MB（防止把错误页误当程序替换）
fn validate_pe_exe(exe_path: &Path) -> Result<u64, String> {
    let meta = fs::metadata(exe_path)
        .map_err(|e| format!("无法读取下载后的程序属性 ({}): {}", exe_path.display(), e))?;
    let len = meta.len();
    if len < 1_000_000 {
        return Err(format!(
            "下载的 exe 体积异常偏小（{} 字节），已中止替换以确保安全。",
            len
        ));
    }
    let bytes = fs::read(exe_path)
        .map_err(|e| format!("无法读取下载后的程序文件 ({}): {}", exe_path.display(), e))?;
    if bytes.len() < 2 || bytes[0] != b'M' || bytes[1] != b'Z' {
        return Err("下载文件不是合法的 Windows 可执行程序（缺少 MZ 头），已中止更新。".to_string());
    }
    Ok(len)
}

fn ps_single_quote(s: &str) -> String {
    s.replace('\'', "''")
}

/// 纯 Rust 实现 UTF-16LE + Base64 编码，供 `powershell.exe -EncodedCommand` 安全承载任意中文/空格路径
pub fn encode_powershell_utf16le_base64(script: &str) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = *chunk.get(1).unwrap_or(&0) as usize;
        let b2 = *chunk.get(2).unwrap_or(&0) as usize;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) & 0x3F] as char);
        out.push(TABLE[(n >> 12) & 0x3F] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) & 0x3F] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n & 0x3F] as char
        } else {
            '='
        });
    }
    out
}

/// 生成安全原子替换并自动重启的隐藏 PowerShell 脚本（支持回滚保护与可选 `dump-inspector.exe` 同步替换）
fn build_updater_powershell_script(
    pid_to_wait: u32,
    staged_exe: &Path,
    target_exe: &Path,
    staged_dump_exe: Option<&Path>,
    target_dump_exe: Option<&Path>,
    staging_root: &Path,
    expected_sha256: &str,
) -> String {
    let target_dir = target_exe
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_string_lossy()
        .into_owned();
    let dump_block = match (staged_dump_exe, target_dump_exe) {
        (Some(sd), Some(td)) => format!(
            r#"
# Keep the optional inspector if it is in use or cannot be updated.
if ([IO.File]::Exists('{td}')) {{
    $helper = '{td}.' + [guid]::NewGuid().ToString('N') + '.new'
    try {{
        [IO.File]::Copy('{sd}', $helper, $false)
        $priorHelper = $helper + '.previous'
        [IO.File]::Replace($helper, '{td}', $priorHelper)
        Remove-Item -LiteralPath $priorHelper -Force -ErrorAction SilentlyContinue
    }} catch {{ Write-Warning 'Inspector update skipped.' }}
    finally {{ Remove-Item -LiteralPath $helper -Force -ErrorAction SilentlyContinue }}
}}"#,
            sd = ps_single_quote(&sd.to_string_lossy()),
            td = ps_single_quote(&td.to_string_lossy()),
        ),
        _ => String::new(),
    };

    format!(
        r#"$ErrorActionPreference = 'Stop'
$pidToWait = {pid}
$staged = '{staged}'
$target = '{target}'
$workDir = '{work_dir}'
$tmpRoot = '{tmp_root}'
$expected = '{expected}'
$base = $target + '.' + [guid]::NewGuid().ToString('N')
$candidate = $base + '.new'
$backup = $base + '.bak'
$oldHash = $null
function Digest([string]$file) {{ (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash }}
try {{
    $oldProcess = Get-Process -Id $pidToWait -ErrorAction SilentlyContinue
    if ($oldProcess -and -not $oldProcess.WaitForExit(60000)) {{ exit 1 }}
    $oldHash = Digest $target
    # Copy to the installation volume before replacing. Never copy over a live EXE.
    [IO.File]::Copy($staged, $candidate, $false)
    if ((Digest $candidate) -ne $expected) {{ throw 'Candidate verification failed.' }}
    [IO.File]::Replace($candidate, $target, $backup)
    if ((Digest $backup) -ne $oldHash -or (Digest $target) -ne $expected) {{
        throw 'Replacement verification failed.'
    }}
    $child = Start-Process -FilePath $target -WorkingDirectory $workDir -PassThru
    if ($child.WaitForExit(3000) -and $child.ExitCode -ne 0) {{ throw 'Restart failed.' }}
}} catch {{
    # Only restore a verified backup generated by THIS transaction.
    if ($oldHash -and [IO.File]::Exists($backup) -and (Digest $backup) -eq $oldHash) {{
        if ([IO.File]::Exists($target)) {{
            $failed = $base + '.failed'
            [IO.File]::Replace($backup, $target, $failed)
            Remove-Item -LiteralPath $failed -Force -ErrorAction SilentlyContinue
        }} else {{
            [IO.File]::Move($backup, $target)
        }}
    }}
    if ($oldHash -and [IO.File]::Exists($target) -and (Digest $target) -eq $oldHash) {{
        Start-Process -FilePath $target -WorkingDirectory $workDir
    }}
    exit 1
}} finally {{
    Remove-Item -LiteralPath $candidate -Force -ErrorAction SilentlyContinue
}}
# Retain the validated previous binary for manual recovery after a later failure.
{dump_block}
Remove-Item -LiteralPath $tmpRoot -Recurse -Force -ErrorAction SilentlyContinue
"#,
        pid = pid_to_wait,
        staged = ps_single_quote(&staged_exe.to_string_lossy()),
        target = ps_single_quote(&target_exe.to_string_lossy()),
        expected = ps_single_quote(expected_sha256),
        work_dir = ps_single_quote(&target_dir),
        tmp_root = ps_single_quote(&staging_root.to_string_lossy()),
        dump_block = dump_block,
    )
}

fn release_asset_digest(
    metadata: &[u8],
    tag: &str,
    name: &str,
    url: &str,
) -> Result<String, String> {
    let release: serde_json::Value = serde_json::from_slice(metadata).map_err(|e| e.to_string())?;
    let digest = release["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| {
            release["tag_name"] == tag && a["name"] == name && a["browser_download_url"] == url
        })
        .and_then(|asset| asset["digest"].as_str())
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .filter(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
    digest
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| "缺少对应附件的官方 SHA-256，请前往 Releases 手动验证。".into())
}

fn file_digest(reader: &mut impl std::io::Read) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    std::io::copy(reader, &mut hash).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", hash.finalize()))
}

fn verify_asset(reader: &mut impl std::io::Read, expected: &str) -> Result<(), String> {
    if !file_digest(reader)?.eq_ignore_ascii_case(expected) {
        return Err("SHA-256 校验失败，已取消更新。".into());
    }
    Ok(())
}

fn prepare_download(
    remote_tag: &str,
    asset_name: &str,
    download_url: &str,
    is_zip: bool,
    lang: UiLang,
) -> Result<PendingSwap, String> {
    let target_exe = std::env::current_exe()
        .map_err(|e| format!("无法定位当前程序路径: {}", e))?;
    let target_dir = target_exe
        .parent()
        .ok_or_else(|| "无法确定当前程序所在目录".to_string())?;

    // 0. 预先检测安装目录写权限，避免下载完才报错
    let write_probe = target_dir.join(".kw_update_write_probe.tmp");
    fs::write(&write_probe, b"ok").map_err(|e| {
        format!(
            "{} ({}): {}",
            tr(
                lang,
                "当前程序所在目录无写入权限（如放在 C:\\Program Files 下请改放到普通目录或以管理员身份运行）",
                "No write permission in executable directory",
            ),
            target_dir.display(),
            e
        )
    })?;
    let _ = fs::remove_file(&write_probe);

    // 1. 校验标签与附件 URL 并创建独立临时目录，下载前核取官方 SHA-256 摘要
    let valid_component = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    };
    if !valid_component(remote_tag)
        || !valid_component(asset_name)
        || download_url != format!("{RELEASES_PAGE_URL}/download/{remote_tag}/{asset_name}")
    {
        return Err("Invalid release asset URL".into());
    }
    let staging = crate::temp_util::StagingTempDir::with_prefix("KovaaksTelemetryUpdate-")
        .map_err(|e| e.to_string())?;
    let tag_dir = staging.path();
    let curl = find_curl_exe();
    let api = format!(
        "https://api.github.com/repos/{}/{}/releases/tags/{}",
        GITHUB_REPO_OWNER, GITHUB_REPO_NAME, remote_tag
    );
    let metadata = run_hidden_command(
        curl,
        &[
            "-fsS",
            "--max-time",
            "20",
            "-H",
            "User-Agent: Kovaaks-Telemetry",
            &api,
        ],
    )?;
    if !metadata.status.success() {
        return Err("无法获取官方 SHA-256，请前往 Releases 手动验证。".into());
    }
    let expected = release_asset_digest(&metadata.stdout, remote_tag, asset_name, download_url)?;
    let download_file = tag_dir.join(asset_name);
    let dl_str = download_file.to_string_lossy().into_owned();

    // 2. 下载 Release 附件
    let dl_out = run_hidden_command(
        curl,
        &[
            "-fSL",
            "--connect-timeout",
            "10",
            "--max-time",
            "240",
            "-H",
            "User-Agent: Mozilla/5.0",
            "-o",
            &dl_str,
            download_url,
        ],
    )?;
    if !dl_out.status.success() {
        let err = String::from_utf8_lossy(&dl_out.stderr);
        return Err(format!(
            "{}: {}",
            tr(
                lang,
                "下载更新包失败（请检查网络/代理或前往 Releases 页面手动下载）",
                "Failed to download update package",
            ),
            err.trim()
        ));
    }

    let dl_len = fs::metadata(&download_file).map(|m| m.len()).unwrap_or(0);
    if dl_len < 1_000_000 {
        return Err(format!(
            "下载文件体积异常偏小（{} 字节），已取消更新。",
            dl_len
        ));
    }

    // 解包前核对下载附件的官方 SHA-256 摘要
    verify_asset(
        &mut fs::File::open(&download_file).map_err(|e| e.to_string())?,
        &expected,
    )?;

    // 3. 若为 zip 则解压并提取 exe；若为 exe 则直接校验
    let (staged_exe, staged_dump_exe) = if is_zip {
        let extract_dir = tag_dir.join("extracted");
        fs::create_dir_all(&extract_dir)
            .map_err(|e| format!("创建解压目录失败 ({}): {}", extract_dir.display(), e))?;
        let ex_str = extract_dir.to_string_lossy().into_owned();

        let tar_bin = if Path::new(r"C:\Windows\System32\tar.exe").is_file() {
            r"C:\Windows\System32\tar.exe"
        } else {
            "tar.exe"
        };
        let tar_ok = run_hidden_command(tar_bin, &["-xf", &dl_str, "-C", &ex_str])
            .map(|o| o.status.success())
            .unwrap_or(false);

        if !tar_ok {
            let ps_script = format!(
                "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                ps_single_quote(&dl_str),
                ps_single_quote(&ex_str)
            );
            let ps_out = run_hidden_command(
                "powershell.exe",
                &[
                    "-NoProfile",
                    "-NonInteractive",
                    "-WindowStyle",
                    "Hidden",
                    "-Command",
                    &ps_script,
                ],
            )?;
            if !ps_out.status.success() {
                return Err(format!(
                    "解压更新包失败：{}",
                    String::from_utf8_lossy(&ps_out.stderr).trim()
                ));
            }
        }

        let main_exe = find_file_recursive_ci(&extract_dir, "kovaaks-telemetry.exe")
            .ok_or_else(|| "更新压缩包内未找到 kovaaks-telemetry.exe".to_string())?;
        let dump_exe = find_file_recursive_ci(&extract_dir, "dump-inspector.exe");
        (main_exe, dump_exe)
    } else {
        (download_file.clone(), None)
    };

    let new_exe_len = validate_pe_exe(&staged_exe)?;

    // 4. Retain the verified candidate until the GUI can request a clean shutdown.
    let sha256 = file_digest(&mut fs::File::open(&staged_exe).map_err(|e| e.to_string())?)?;
    let target_dump_exe = staged_dump_exe
        .as_ref()
        .map(|_| target_dir.join("dump-inspector.exe"));
    let script = build_updater_powershell_script(
        std::process::id(),
        &staged_exe,
        &target_exe,
        staged_dump_exe.as_deref(),
        target_dump_exe.as_deref(),
        tag_dir,
        &sha256,
    );
    Ok(PendingSwap {
        staging,
        script,
        tag: remote_tag.to_string(),
        sha256,
        size: new_exe_len,
    })
}

#[cfg(windows)]
fn launch_swap(script: &str) -> Result<(), String> {
    let encoded = encode_powershell_utf16le_base64(script);
    Command::new("powershell.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-EncodedCommand",
            &encoded,
        ])
        .spawn()
        .map_err(|e| format!("启动后台更新替换脚本失败: {}", e))?;
    Ok(())
}

#[cfg(not(windows))]
fn launch_swap(_script: &str) -> Result<(), String> {
    Err("仅在 Windows 平台支持一键自动更新覆盖。".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_pending() -> PendingSwap {
        PendingSwap {
            staging: crate::temp_util::StagingTempDir::with_prefix("kw-update-test-").unwrap(),
            script: "test".into(),
            tag: "v9.9.9".into(),
            sha256: "a".repeat(64),
            size: 42,
        }
    }

    #[test]
    fn failed_launch_restores_latest_settings_and_discards_staging() {
        let root = crate::temp_util::StagingTempDir::with_prefix("kw-update-test-root-").unwrap();
        let pending = fake_pending();
        let stage_path = pending.staging.path().to_owned();
        let mut settings = AppSettings {
            data_save_dir: "changed-during-download".into(),
            installed_release_tag: "v1.0.0".into(),
            ..Default::default()
        };
        let result = pending.schedule(root.path(), &mut settings, |_| Err("launch failure".into()));
        assert!(result.is_err());
        assert!(!stage_path.exists());
        let saved = crate::gui::settings::load_app_settings(root.path());
        assert_eq!(settings.installed_release_tag, "v1.0.0");
        assert_eq!(saved.installed_release_tag, "v1.0.0");
        assert_eq!(saved.data_save_dir, "changed-during-download");
    }

    #[test]
    fn scheduled_restart_preserves_edits_made_while_downloading() {
        let root = crate::temp_util::StagingTempDir::with_prefix("kw-update-test-root-").unwrap();
        let pending = fake_pending();
        let stage_path = pending.staging.path().to_owned();
        let mut settings = AppSettings {
            data_save_dir: "my-new-location".into(),
            ..Default::default()
        };
        pending.schedule(root.path(), &mut settings, |_| Ok(())).unwrap();
        assert!(stage_path.exists());
        fs::remove_dir(stage_path).unwrap();
        let saved = crate::gui::settings::load_app_settings(root.path());
        assert_eq!(saved.data_save_dir, "my-new-location");
        assert_eq!(saved.installed_release_tag, "v9.9.9");
        assert_eq!(saved.installed_exe_size, 42);
        assert_eq!(settings.installed_exe_sha256, "a".repeat(64));
    }

    #[test]
    fn test_parse_semver_and_location_headers() {
        assert_eq!(parse_semver_tag("v0.1.3"), Some((0, 1, 3)));
        assert_eq!(parse_semver_tag("1.0.0"), Some((1, 0, 0)));
        assert_eq!(parse_semver_tag("v2.3-beta.1"), Some((2, 3, 0)));
        assert_eq!(parse_semver_tag("invalid"), None);

        let sample_headers = concat!(
            "HTTP/1.1 302 Found\r\n",
            "Content-Type: text/html; charset=utf-8\r\n",
            "Location: https://github.com/mc30137/Kovaaks-Telemetry/releases/tag/v0.1.3\r\n",
            "Content-Length: 0\r\n",
        );
        assert_eq!(
            extract_location_tag_from_headers(sample_headers).as_deref(),
            Some("v0.1.3")
        );

        let redirect_headers = concat!(
            "HTTP/1.1 302 Found\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 11340308\r\n\r\n"
        );
        assert_eq!(
            parse_content_length_from_headers(redirect_headers),
            Some(11_340_308)
        );
    }

    #[test]
    fn test_extract_and_select_github_release_assets() {
        let html = r#"
        <div>
          <a href="/mc30137/Kovaaks-Telemetry/releases/download/v0.1.3/kovaaks-telemetry-windows-x64.zip" rel="nofollow">zip</a>
          <a href="/mc30137/Kovaaks-Telemetry/releases/download/v0.1.3/kovaaks-telemetry.exe" rel="nofollow">exe</a>
          <a href="/mc30137/Kovaaks-Telemetry/archive/refs/tags/v0.1.3.zip" rel="nofollow">Source</a>
        </div>
        "#;
        let assets = extract_release_assets_from_html(html);
        assert_eq!(assets.len(), 2);
        let (pref, is_zip) = select_preferred_release_asset(&assets).unwrap();
        assert!(is_zip);
        assert_eq!(pref.name, "kovaaks-telemetry-windows-x64.zip");
        assert_eq!(
            pref.download_url,
            "https://github.com/mc30137/Kovaaks-Telemetry/releases/download/v0.1.3/kovaaks-telemetry-windows-x64.zip"
        );
    }

    #[test]
    fn digest_must_match_the_exact_asset_before_unpacking() {
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let json = serde_json::json!({
            "tag_name": "v1",
            "assets": [{
                "name": "app.zip",
                "browser_download_url": "url",
                "digest": format!("sha256:{digest}")
            }]
        });
        let data = serde_json::to_vec(&json).unwrap();
        assert_eq!(
            release_asset_digest(&data, "v1", "app.zip", "url").unwrap(),
            digest
        );
        assert!(release_asset_digest(&data, "v2", "app.zip", "url").is_err());
        assert!(release_asset_digest(&data, "v1", "other.zip", "url").is_err());
        assert!(
            release_asset_digest(br#"{"tag_name":"v1","assets":[]}"#, "v1", "app.zip", "url")
                .is_err()
        );
        assert!(verify_asset(&mut &b"abc"[..], digest).is_ok());
        assert!(verify_asset(&mut &b"abd"[..], digest).is_err());
    }

    #[test]
    fn test_evaluate_release_status_and_ps_script_encoding() {
        let zip_asset = ReleaseAssetInfo {
            name: "kovaaks-telemetry-windows-x64.zip".to_string(),
            download_url: "https://example.com/app.zip".to_string(),
        };

        // 1. 标准 SemVer 升级：v1.0.0 -> v1.0.1
        assert!(matches!(
            evaluate_release_status(
                "v1.0.0",
                "",
                false,
                "v1.0.1",
                &zip_asset,
                true,
                Some(11_000_000),
            ),
            UpdateStatus::UpdateAvailable { .. }
        ));

        // 1b. 不同标签且本地摘要不匹配时，不能仅靠文件大小推断为同一个版本
        assert!(matches!(
            evaluate_release_status(
                "v1.0.0",
                "v1.0.1",
                false,
                "v1.0.1",
                &zip_asset,
                true,
                Some(11_340_308),
            ),
            UpdateStatus::UpdateAvailable { .. }
        ));

        // 2. 通过一键更新记录的 Tag 且 SHA-256 匹配：v0.1.3 -> v0.1.4 准确识别新版本，且等于 v0.1.3 时判为最新
        assert!(matches!(
            evaluate_release_status(
                "v1.0.0",
                "v0.1.3",
                true,
                "v0.1.3",
                &zip_asset,
                true,
                Some(11_340_308),
            ),
            UpdateStatus::UpToDate { .. }
        ));
        assert!(matches!(
            evaluate_release_status(
                "v1.0.0",
                "v0.1.3",
                true,
                "v0.1.4",
                &zip_asset,
                true,
                Some(11_400_000),
            ),
            UpdateStatus::UpdateAvailable { .. }
        ));

        // 3. 本地已编译新版 v1.0.0、GitHub 仍停在 v0.1.3：不误报“必须降级”，仅作说明
        assert!(matches!(
            evaluate_release_status(
                "v1.0.0",
                "",
                false,
                "v0.1.3",
                &zip_asset,
                true,
                Some(11_340_308),
            ),
            UpdateStatus::RemoteOlderNote { .. }
        ));

        // 4. PowerShell 替换脚本生成与 UTF-16LE Base64 编码
        let script = build_updater_powershell_script(
            4242,
            Path::new(r"C:\Temp\中文 目录\kovaaks-telemetry.exe"),
            Path::new(r"D:\Tools\KovaaK's Telemetry\kovaaks-telemetry.exe"),
            None,
            None,
            Path::new(r"C:\Temp\KovaaksTelemetryUpdate"),
            &"a".repeat(64),
        );
        assert!(script.contains("Get-Process -Id $pidToWait"));
        assert!(script.contains(".bak"));
        assert!(script.contains("[IO.File]::Replace($candidate, $target, $backup)"));
        assert!(script.contains("(Digest $candidate) -ne $expected"));
        assert!(script.contains("(Digest $backup) -eq $oldHash"));
        assert!(script.contains("[IO.File]::Replace($backup, $target, $failed)"));
        assert!(!script.contains("Copy-Item -LiteralPath $staged -Destination $target"));
        assert!(!script.contains("Remove-Item -LiteralPath $backup"));
        assert!(script.contains("Start-Process"));
        assert!(script.contains("KovaaK''s Telemetry"));
        let b64 = encode_powershell_utf16le_base64(&script);
        assert!(!b64.is_empty());
        assert_eq!(b64.len() % 4, 0);
    }

    #[test]
    fn test_valid_installed_release_tag_checks_exe_sha256() {
        let sha_a = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let sha_b = "0000000000000000000000000000000000000000000000000000000000000000";
        // 1. 当前 exe 摘要与记录不一致 -> 拒绝旧标签残留
        assert_eq!(
            valid_installed_release_tag("v1.2.1", sha_a, Some(sha_b)),
            None
        );
        // 2. 记录的 installed_exe_sha256 为空 -> 拒绝采信
        assert_eq!(
            valid_installed_release_tag("v1.2.1", "", Some(sha_a)),
            None
        );
        // 3. 当前 exe 摘要精确匹配（忽略十六进制大小写）-> 采信已安装 Release 标签
        assert_eq!(
            valid_installed_release_tag(" v1.2.4 ", sha_a, Some(&sha_a.to_ascii_uppercase())),
            Some("v1.2.4")
        );
    }
}
