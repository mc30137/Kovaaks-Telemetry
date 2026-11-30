//! AI Coach 简报内嵌面板、长期 3D 画像读取与对账诊断日志视图 (`src/gui/coach_panel.rs`)。
//!
//! 职责：
//! 1. 通过后台工作线程调用当前数据保存目录下的 `AI Coach/ac_brief.py`
//!    （强制 `PYTHONIOENCODING=utf-8` 并注入 `KOVAAKS_ROUTE3_SESSIONS_DIR` / `KOVAAKS_GAME_DIR`），
//!    支持按当前场景生成最新简报、分析最新未读局、刷新长期 3D 记忆画像（`--sync-memory`）、
//!    复盘 `exported_sessions/` 导出对局（`--exported`）与生成灵敏度客观对照表（`--sens-audit`）。
//! 2. 原样展示 `ac_brief.py` 输出的 Markdown 简报（宽表走横向滚动，避免被侧栏挤压）。
//! 3. 直接读取当前工作区 `AI Coach/memory/player_profile.md` 并提取 `AUTO-ROUTE3` 长期 3D 画像块。
//! 4. 读取当前保存目录下的 `telemetry_reconcile.log` 对账状态跳变日志。
//!
//! 国际化约定：所有运行状态均以 [`JobStatusKind`] 枚举保存，渲染时按当前 [`UiLang`]
//! 现场格式化，因此切换语言后历史状态消息会同步切换，不会残留上一个语言的硬编码文案。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use eframe::egui::{self, Align, Layout, Margin, RichText, Rounding, ScrollArea, Stroke, Vec2};

use crate::gui::i18n::{tr, UiLang};
use crate::gui::settings::{ai_coach_dir_for_save_dir, sessions_dir_for_save_dir, AppUiMode};
use crate::gui::theme::palette;
use crate::gui::widgets::render_segmented_pill_bar;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const DEFAULT_PYTHON_EXE: &str = r"C:\Windows\py.exe";

/// AI Coach 面板内部子视图切换
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoachSubView {
    /// 单局 AI Coach 诊断简报（stdout 原样透传 + 分节高亮）
    BriefOutput,
    /// `player_profile.md` 中的 `AUTO-ROUTE3` 3D 生物力学画像与长期基线
    Route3Profile,
    /// `output/telemetry_reconcile.log` 采集与 `.perf` 对账诊断日志
    ReconcileLog,
}

/// 后台任务状态机的「无参数基类型」。
///
/// 只保存可枚举的语义，不保存任何已格式化的中/英文文本；具体文案由
/// [`JobStatusKind::format_message`] 按渲染时的 [`UiLang`] 生成，
/// 从根上避免「任务开始时是中文、切英文后仍显示中文」的硬编码残留。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JobStatusKind {
    #[default]
    Ready,
    Running,
    Success,
    ScriptMissing,
    ExitCodeInvalid,
    SpawnFailed,
}

impl JobStatusKind {
    /// 状态基座文案（带参数的场景由 [`JobStatus::format_message`] 在此结果上追加细节）
    pub fn format_message(&self, lang: UiLang) -> String {
        match self {
            Self::Ready => tr(
                lang,
                "就绪：点击上方按钮可针对当前场景生成 AI Coach 诊断简报、复盘导出对局、生成灵敏度客观对照表或同步 3D 记忆画像。",
                "Ready: click a button above to generate an AI Coach brief, audit exported runs, build the objective sensitivity table, or sync the 3D memory profile.",
            ),
            Self::Running => tr(lang, "正在后台执行…", "Running in the background…"),
            Self::Success => tr(lang, "执行成功", "Completed successfully"),
            Self::ScriptMissing => tr(
                lang,
                "未找到 AI Coach 脚本，请前往「软件设置」点击「生成 / 更新 Agent 引导文件」。",
                "AI Coach script not found. Open Settings and click 'Generate / Update Agent Files'.",
            ),
            Self::ExitCodeInvalid => tr(
                lang,
                "脚本退出码异常，请查看下方输出详情。",
                "The script exited with a non-zero code; check the details below.",
            ),
            Self::SpawnFailed => tr(
                lang,
                "无法启动 Python 子进程，请确认本机已安装 Python 3.8+。",
                "Failed to launch the Python subprocess. Make sure Python 3.8+ is installed.",
            ),
        }
        .to_string()
    }
}

/// 后台任务状态（基类型 + 可选参数细节），渲染时按语言现场组装。
#[derive(Debug, Clone, Default)]
struct JobStatus {
    kind: JobStatusKind,
    detail: String,
}

impl JobStatus {
    fn new(kind: JobStatusKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }

    /// 按当前界面语言格式化完整状态文案（切换语言后旧状态同样即时双语化）。
    fn format_message(&self, lang: UiLang) -> String {
        let base = self.kind.format_message(lang);
        if self.detail.is_empty() {
            return base;
        }
        match self.kind {
            JobStatusKind::Running => match lang {
                UiLang::Zh => format!("正在后台执行：{} ...", self.detail),
                UiLang::En => format!("Running in the background: {} ...", self.detail),
            },
            JobStatusKind::Success => match lang {
                UiLang::Zh => format!("执行成功 ({})", self.detail),
                UiLang::En => format!("Completed successfully ({})", self.detail),
            },
            JobStatusKind::ScriptMissing => match lang {
                UiLang::Zh => format!(
                    "未找到 AI Coach 脚本：{}，请前往「软件设置」点击「生成 / 更新 Agent 引导文件」。",
                    self.detail
                ),
                UiLang::En => format!(
                    "AI Coach script not found: {}. Open Settings and click 'Generate / Update Agent Files'.",
                    self.detail
                ),
            },
            JobStatusKind::ExitCodeInvalid => match lang {
                UiLang::Zh => format!(
                    "脚本退出码异常 ({})：请查看下方输出详情",
                    self.detail
                ),
                UiLang::En => format!(
                    "The script exited with code {}; check the details below",
                    self.detail
                ),
            },
            JobStatusKind::SpawnFailed => match lang {
                UiLang::Zh => format!(
                    "无法启动 Python 子进程 ({})：请确认本机已安装 Python 3.8+ 并检查脚本路径",
                    self.detail
                ),
                UiLang::En => format!(
                    "Failed to launch the Python subprocess ({}). Make sure Python 3.8+ is installed and the script path is valid",
                    self.detail
                ),
            },
            JobStatusKind::Ready => base,
        }
    }
}

/// Python 子进程启动失败时保留的原始参数（渲染时再双语化提示，避免写入中文死文案）。
#[derive(Debug, Clone, Default)]
struct SpawnFailure {
    py_bin: String,
    err: String,
    script: String,
    command: String,
}

#[derive(Debug, Clone, Default)]
struct AsyncJobState {
    running: bool,
    last_command: String,
    brief_output: String,
    status: JobStatus,
    needs_profile_reload: bool,
    spawn_failure: Option<SpawnFailure>,
}

/// `player_profile.md` 读取状态（文案全部延迟到渲染期按语言生成）
#[derive(Debug, Clone, Default)]
enum ProfileViewState {
    #[default]
    NoWorkspace,
    MissingFile {
        path: String,
    },
    Loaded {
        /// `AUTO-ROUTE3` 区块；`None` 表示文件中缺少标记
        route3_block: Option<String>,
        full: String,
    },
}

/// `telemetry_reconcile.log` 读取状态
#[derive(Debug, Clone, Default)]
enum ReconcileLogState {
    #[default]
    Missing,
    Loaded {
        path: String,
        shown: usize,
        total: usize,
        body: String,
    },
}

pub struct AiCoachPanel {
    pub sub_view: CoachSubView,
    pub script_path: String,
    pub profile_path: String,
    pub route3_sessions_dir: PathBuf,
    pub kovaaks_game_dir: Option<PathBuf>,
    pub custom_run_id: String,
    pub trend_count: u32,
    pub include_raw_l0: bool,
    pub no_mark_state: bool,
    job: Arc<Mutex<AsyncJobState>>,
    profile_view: ProfileViewState,
    reconcile_log: ReconcileLogState,
    last_loaded_scenario: String,
    /// 简洁模式「复制数据与提示词」的最近一次反馈
    simple_copy_status: Option<(bool, String)>,
}

impl Default for AiCoachPanel {
    fn default() -> Self {
        let mut panel = Self {
            sub_view: CoachSubView::BriefOutput,
            script_path: String::new(),
            profile_path: String::new(),
            route3_sessions_dir: PathBuf::new(),
            kovaaks_game_dir: None,
            custom_run_id: String::new(),
            trend_count: 6,
            include_raw_l0: false,
            no_mark_state: true,
            job: Arc::new(Mutex::new(AsyncJobState {
                running: false,
                last_command: String::new(),
                brief_output: String::new(),
                status: JobStatus::default(),
                needs_profile_reload: false,
                spawn_failure: None,
            })),
            profile_view: ProfileViewState::NoWorkspace,
            reconcile_log: ReconcileLogState::Missing,
            last_loaded_scenario: String::new(),
            simple_copy_status: None,
        };
        panel.reload_profile_and_log(Path::new("output"));
        panel
    }
}

impl AiCoachPanel {
    /// 同步当前数据保存目录与可选 KovaaK's 游戏目录，动态绑定 `AI Coach/ac_brief.py` 与记忆文件。
    pub fn sync_workspace(&mut self, save_dir: &Path, kovaaks_game_dir: Option<&Path>) {
        let coach_dir = ai_coach_dir_for_save_dir(save_dir);
        let new_script = coach_dir.join("ac_brief.py").to_string_lossy().into_owned();
        let new_profile = coach_dir
            .join("memory")
            .join("player_profile.md")
            .to_string_lossy()
            .into_owned();
        let new_sessions = sessions_dir_for_save_dir(save_dir);
        let new_game = kovaaks_game_dir.map(|p| p.to_path_buf());

        let changed = self.script_path != new_script
            || self.profile_path != new_profile
            || self.route3_sessions_dir != new_sessions
            || self.kovaaks_game_dir != new_game;

        self.script_path = new_script;
        self.profile_path = new_profile;
        self.route3_sessions_dir = new_sessions;
        self.kovaaks_game_dir = new_game;

        if changed {
            self.reload_profile_and_log(save_dir);
        }
    }

    /// 刷新读取 `player_profile.md`（提取 `AUTO-ROUTE3` 区块）与 `telemetry_reconcile.log`
    pub fn reload_profile_and_log(&mut self, output_dir: &Path) {
        if self.profile_path.is_empty() {
            self.profile_view = ProfileViewState::NoWorkspace;
        } else {
            match fs::read_to_string(&self.profile_path) {
                Ok(raw) => {
                    let route3_block = extract_auto_route3_block(&raw);
                    self.profile_view = ProfileViewState::Loaded {
                        route3_block,
                        full: raw,
                    };
                }
                Err(_) => {
                    self.profile_view = ProfileViewState::MissingFile {
                        path: self.profile_path.clone(),
                    };
                }
            }
        }

        let log_candidates = [
            output_dir.join("telemetry_reconcile.log"),
            PathBuf::from("output").join("telemetry_reconcile.log"),
        ];
        let mut loaded_log = None;
        for p in &log_candidates {
            if let Ok(s) = fs::read_to_string(p) {
                loaded_log = Some((p.display().to_string(), s));
                break;
            }
        }
        self.reconcile_log = match loaded_log {
            Some((path, content)) => {
                let lines: Vec<&str> = content.lines().collect();
                let start = lines.len().saturating_sub(200);
                ReconcileLogState::Loaded {
                    path,
                    shown: lines.len() - start,
                    total: lines.len(),
                    body: lines[start..].join("\n"),
                }
            }
            None => ReconcileLogState::Missing,
        };
    }

    /// 启动后台子进程执行 `AI Coach/ac_brief.py`
    pub fn spawn_ac_brief_command(&mut self, args: Vec<String>, _output_dir_for_refresh: PathBuf) {
        if let Ok(guard) = self.job.lock() {
            if guard.running {
                return;
            }
        }

        let script = self.script_path.clone();
        let sessions_env = self.route3_sessions_dir.clone();
        let game_env = self.kovaaks_game_dir.clone();
        let job_arc = self.job.clone();

        if script.is_empty() || !Path::new(&script).is_file() {
            if let Ok(mut guard) = job_arc.lock() {
                guard.status = JobStatus::new(JobStatusKind::ScriptMissing, script);
                guard.spawn_failure = None;
            }
            return;
        }

        let cmd_preview = format!("py \"{}\" {}", script, args.join(" "));
        if let Ok(mut guard) = job_arc.lock() {
            guard.running = true;
            guard.last_command = cmd_preview.clone();
            guard.status = JobStatus::new(JobStatusKind::Running, cmd_preview.clone());
            guard.spawn_failure = None;
        }

        thread::Builder::new()
            .name("ai-coach-brief-runner".to_string())
            .spawn(move || {
                let py_bin = if Path::new(DEFAULT_PYTHON_EXE).exists() {
                    DEFAULT_PYTHON_EXE
                } else {
                    "py"
                };

                let mut cmd = Command::new(py_bin);
                #[cfg(windows)]
                cmd.creation_flags(CREATE_NO_WINDOW);
                cmd.arg(&script);
                for a in &args {
                    cmd.arg(a);
                }
                cmd.env("PYTHONIOENCODING", "utf-8");
                if !sessions_env.as_os_str().is_empty() {
                    cmd.env("KOVAAKS_ROUTE3_SESSIONS_DIR", &sessions_env);
                }
                if let Some(ref kd) = game_env {
                    if !kd.as_os_str().is_empty() {
                        cmd.env("KOVAAKS_GAME_DIR", kd);
                    }
                }
                if let Some(parent) = Path::new(&script).parent() {
                    if parent.exists() {
                        cmd.current_dir(parent);
                    }
                }

                let output_res = cmd.output();
                match output_res {
                    Ok(out) => {
                        let stdout_str = String::from_utf8_lossy(&out.stdout).into_owned();
                        let stderr_str = String::from_utf8_lossy(&out.stderr).into_owned();
                        let combined = if stderr_str.trim().is_empty() {
                            stdout_str
                        } else if stdout_str.trim().is_empty() {
                            stderr_str
                        } else {
                            format!("{}\n\n[stderr]\n{}", stdout_str, stderr_str)
                        };

                        let ok = out.status.success();
                        if let Ok(mut guard) = job_arc.lock() {
                            guard.running = false;
                            guard.brief_output = combined;
                            guard.needs_profile_reload = true;
                            guard.spawn_failure = None;
                            guard.status = if ok {
                                JobStatus::new(JobStatusKind::Success, cmd_preview)
                            } else {
                                JobStatus::new(
                                    JobStatusKind::ExitCodeInvalid,
                                    format!("{:?}", out.status.code()),
                                )
                            };
                        }
                    }
                    Err(err) => {
                        if let Ok(mut guard) = job_arc.lock() {
                            guard.running = false;
                            guard.brief_output.clear();
                            guard.status = JobStatus::new(
                                JobStatusKind::SpawnFailed,
                                format!("{} | {}", py_bin, err),
                            );
                            guard.spawn_failure = Some(SpawnFailure {
                                py_bin: py_bin.to_string(),
                                err: err.to_string(),
                                script: script.clone(),
                                command: cmd_preview.clone(),
                            });
                        }
                    }
                }
            })
            .ok();
    }

    /// 渲染 AI Coach 简报与长期画像内嵌标签页
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        current_scenario: &str,
        sessions_dir: &Path,
        lang: UiLang,
        ui_mode: AppUiMode,
    ) {
        let output_dir = sessions_dir.parent().unwrap_or(sessions_dir).to_path_buf();

        // 简洁模式：隐藏本地 Agent 自动化工作流，只保留手动复制数据与提示词入口。
        if ui_mode.is_simple() {
            self.render_simple_mode_view(ui, current_scenario, sessions_dir, lang);
            return;
        }

        // 若用户切换了左侧场景且当前还没有生成过任何简报，提示当前绑定的场景名
        if self.last_loaded_scenario != current_scenario && !current_scenario.is_empty() {
            self.last_loaded_scenario = current_scenario.to_string();
        }

        let (is_running, status, last_cmd, brief_text, spawn_failure, should_reload_profile) = {
            match self.job.lock() {
                Ok(mut g) => {
                    let reload = g.needs_profile_reload;
                    g.needs_profile_reload = false;
                    (
                        g.running,
                        g.status.clone(),
                        g.last_command.clone(),
                        g.brief_output.clone(),
                        g.spawn_failure.clone(),
                        reload,
                    )
                }
                Err(_) => (
                    false,
                    JobStatus::default(),
                    String::new(),
                    String::new(),
                    None,
                    false,
                ),
            }
        };

        if should_reload_profile {
            self.reload_profile_and_log(&output_dir);
        }

        if is_running {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(250));
        }

        // 顶部操作控制卡
        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0_f32, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(16.0, 14.0))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "AI Coach 诊断引擎 & 长期 3D 画像中心",
                            "AI Coach Engine & Long-Term 3D Profile Hub",
                        ))
                        .size(14.5)
                        .strong()
                        .color(palette::CYAN),
                    );
                    ui.add_space(10.0);

                    // Aimlabs 风格子视图切换胶囊
                    let prev_view = self.sub_view;
                    render_segmented_pill_bar(
                        ui,
                        &mut self.sub_view,
                        &[
                            (
                                CoachSubView::BriefOutput,
                                tr(lang, "单局教练简报", "Session Brief"),
                            ),
                            (
                                CoachSubView::Route3Profile,
                                tr(lang, "长期 3D 画像", "3D Profile"),
                            ),
                            (
                                CoachSubView::ReconcileLog,
                                tr(lang, "采集对账日志", "Reconcile Log"),
                            ),
                        ],
                    );
                    if self.sub_view != prev_view
                        && matches!(
                            self.sub_view,
                            CoachSubView::Route3Profile | CoachSubView::ReconcileLog
                        )
                    {
                        self.reload_profile_and_log(&output_dir);
                    }
                });

                ui.add_space(8.0);

                // 快捷触发动作行
                ui.horizontal_wrapped(|ui| {
                    let clean_scen = strip_capture_suffix(current_scenario);
                    let btn_scen_label = if clean_scen.is_empty() {
                        tr(
                            lang,
                            "生成最新 1 局简报 (--last 1)",
                            "Generate Latest Brief (--last 1)",
                        )
                        .to_string()
                    } else {
                        match lang {
                            UiLang::Zh => format!("生成当前场景简报 ({})", clean_scen),
                            UiLang::En => format!("Brief for Scenario ({})", clean_scen),
                        }
                    };

                    if ui
                        .add_enabled(
                            !is_running,
                            egui::Button::new(
                                RichText::new(btn_scen_label)
                                    .strong()
                                    .color(palette::TEXT_DARK),
                            )
                            .fill(palette::CYAN)
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(8.0))
                            .min_size(Vec2::new(0.0, 28.0)),
                        )
                        .clicked()
                    {
                        self.sub_view = CoachSubView::BriefOutput;
                        let mut args = Vec::new();
                        if !clean_scen.is_empty() {
                            args.push("--scenario".to_string());
                            args.push(clean_scen);
                        }
                        args.push("--last".to_string());
                        args.push("1".to_string());
                        args.push("--trend".to_string());
                        args.push(self.trend_count.to_string());
                        if self.no_mark_state {
                            args.push("--no-mark".to_string());
                        }
                        if self.include_raw_l0 {
                            args.push("--raw".to_string());
                        }
                        self.spawn_ac_brief_command(args, output_dir.clone());
                    }

                    if ui
                        .add_enabled(
                            !is_running,
                            egui::Button::new(
                                RichText::new(tr(
                                    lang,
                                    "分析最新未读局 (--new --force)",
                                    "Analyze Latest New (--new --force)",
                                ))
                                .color(palette::TEXT_PRIMARY),
                            ),
                        )
                        .clicked()
                    {
                        self.sub_view = CoachSubView::BriefOutput;
                        let mut args = vec![
                            "--new".to_string(),
                            "--force".to_string(),
                            "--last".to_string(),
                            "1".to_string(),
                        ];
                        if self.no_mark_state {
                            args.push("--no-mark".to_string());
                        }
                        self.spawn_ac_brief_command(args, output_dir.clone());
                    }

                    if ui
                        .add_enabled(
                            !is_running,
                            egui::Button::new(
                                RichText::new(tr(
                                    lang,
                                    "同步 3D 长期记忆 (--sync-memory)",
                                    "Sync 3D Memory (--sync-memory)",
                                ))
                                .strong()
                                .color(palette::GREEN),
                            ),
                        )
                        .clicked()
                    {
                        self.spawn_ac_brief_command(
                            vec!["--sync-memory".to_string()],
                            output_dir.clone(),
                        );
                    }

                    if ui
                        .add_enabled(
                            !is_running,
                            egui::Button::new(
                                RichText::new(tr(
                                    lang,
                                    "最近 15 局列表 (--list 15)",
                                    "Recent 15 Runs (--list 15)",
                                ))
                                .color(palette::TEXT_SECONDARY),
                            ),
                        )
                        .clicked()
                    {
                        self.sub_view = CoachSubView::BriefOutput;
                        self.spawn_ac_brief_command(
                            vec!["--list".to_string(), "15".to_string()],
                            output_dir.clone(),
                        );
                    }

                    // 导出对局复盘：读取 exported_sessions/ 中尚未分析的 Route 3 JSON
                    if ui
                        .add_enabled(
                            !is_running,
                            egui::Button::new(
                                RichText::new(tr(
                                    lang,
                                    "导出对局复盘 (--exported)",
                                    "Exported Runs (--exported)",
                                ))
                                .color(palette::TEAL),
                            ),
                        )
                        .clicked()
                    {
                        self.sub_view = CoachSubView::BriefOutput;
                        let mut args = vec![
                            "--exported".to_string(),
                            "--last".to_string(),
                            "1".to_string(),
                        ];
                        if self.no_mark_state {
                            args.push("--no-mark".to_string());
                        }
                        self.spawn_ac_brief_command(args, output_dir.clone());
                    }

                    // 灵敏度客观对照表：按物理 cm/360° 分档输出纯客观生物力学表
                    if ui
                        .add_enabled(
                            !is_running,
                            egui::Button::new(
                                RichText::new(tr(
                                    lang,
                                    "灵敏度客观对照 (--sens-audit)",
                                    "Sens Audit (--sens-audit)",
                                ))
                                .color(palette::GOLD),
                            ),
                        )
                        .clicked()
                    {
                        self.sub_view = CoachSubView::BriefOutput;
                        // 灵敏度客观对照需跨全部有效 3D 场景按物理 cm/360° 分档，故不注入场景过滤。
                        self.spawn_ac_brief_command(
                            vec!["--sens-audit".to_string()],
                            output_dir.clone(),
                        );
                    }

                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(tr(lang, "指定局号(#):", "Run ID (#):"))
                            .size(11.5)
                            .color(palette::TEXT_SECONDARY),
                    );
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.custom_run_id)
                            .hint_text(tr(lang, "如 1849", "e.g. 1849"))
                            .desired_width(64.0),
                    );
                    let run_trimmed = self.custom_run_id.trim().to_string();
                    let trigger_run = (resp.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                        || ui
                            .add_enabled(
                                !is_running && !run_trimmed.is_empty(),
                                egui::Button::new(tr(lang, "查询 #", "Query #")),
                            )
                            .clicked();
                    if trigger_run && !run_trimmed.is_empty() {
                        self.sub_view = CoachSubView::BriefOutput;
                        let mut args = vec!["--run".to_string(), run_trimmed];
                        if self.no_mark_state {
                            args.push("--no-mark".to_string());
                        }
                        if self.include_raw_l0 {
                            args.push("--raw".to_string());
                        }
                        self.spawn_ac_brief_command(args, output_dir.clone());
                    }

                    ui.checkbox(
                        &mut self.include_raw_l0,
                        tr(lang, "附带 L0 原始输入 (--raw)", "Include Raw L0 (--raw)"),
                    );
                    ui.checkbox(
                        &mut self.no_mark_state,
                        tr(
                            lang,
                            "不改写已读状态 (--no-mark)",
                            "Don't Mark Read (--no-mark)",
                        ),
                    );
                });

                ui.add_space(6.0);
                // 状态提示栏（按当前语言现场格式化，切换语言后即时双语化）
                ui.horizontal(|ui| {
                    let st_color = match status.kind {
                        JobStatusKind::Running => palette::AMBER,
                        JobStatusKind::ScriptMissing
                        | JobStatusKind::ExitCodeInvalid
                        | JobStatusKind::SpawnFailed => palette::RED,
                        JobStatusKind::Ready | JobStatusKind::Success => palette::GREEN,
                    };
                    ui.label(RichText::new("●").color(st_color));
                    ui.label(
                        RichText::new(status.format_message(lang))
                            .size(11.5)
                            .color(st_color),
                    );
                    if !last_cmd.is_empty() {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !brief_text.is_empty()
                                && ui
                                    .small_button(tr(
                                        lang,
                                        "复制简报全文到剪贴板",
                                        "Copy Brief to Clipboard",
                                    ))
                                    .clicked()
                            {
                                ui.output_mut(|o| o.copied_text = brief_text.clone());
                            }
                        });
                    }
                });
            });

        ui.add_space(10.0);

        match self.sub_view {
            CoachSubView::BriefOutput => {
                self.render_brief_output_view(
                    ui,
                    &brief_text,
                    spawn_failure.as_ref(),
                    is_running,
                    current_scenario,
                    lang,
                );
            }
            CoachSubView::Route3Profile => {
                self.render_route3_profile_view(ui, &output_dir, lang);
            }
            CoachSubView::ReconcileLog => {
                self.render_reconcile_log_view(ui, &output_dir, lang);
            }
        }
    }

    /// 简洁模式 AI 教练视图：隐藏极客工作流，只保留「复制数据与提示词」。
    fn render_simple_mode_view(
        &mut self,
        ui: &mut egui::Ui,
        current_scenario: &str,
        sessions_dir: &Path,
        lang: UiLang,
    ) {
        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0_f32, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(20.0, 18.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(tr(lang, "AI 教练 · 简洁模式", "AI Coach · Simple Mode"))
                            .size(18.0)
                            .strong()
                            .color(palette::CYAN),
                    );
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "💡 本地 Agent 自动化模式已隐藏。当前为简洁模式，仅支持手动导出数据。如需使用本地全自动的分析工作流，请在顶栏切换至「专业模式」。",
                            "💡 Local Agent automation is hidden in Simple mode. Only manual data export is available. Switch to Professional in the top bar for the full local workflow.",
                        ))
                        .size(13.0)
                        .color(palette::TEXT_SECONDARY),
                    );
                    ui.add_space(18.0);
                    let btn = egui::Button::new(
                        RichText::new(tr(
                            lang,
                            "📋 复制数据与提示词 (去网页直接发给大模型)",
                            "📋 Copy Data & Prompt (send to a web LLM)",
                        ))
                        .size(14.0)
                        .strong()
                        .color(palette::TEXT_DARK),
                    )
                    .fill(palette::CYAN)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(10.0))
                    .min_size(Vec2::new(380.0, 42.0));
                    if ui.add(btn).clicked() {
                        let (payload, has_data) =
                            build_web_prompt(sessions_dir, current_scenario, lang);
                        ui.output_mut(|o| o.copied_text = payload);
                        self.simple_copy_status = Some((
                            has_data,
                            tr(
                                lang,
                                "已复制最近一局数据与提示词，可直接粘贴到网页大模型。",
                                "Copied latest run data and prompt. Paste it into a web LLM.",
                            )
                            .to_string(),
                        ));
                    }
                    ui.add_space(10.0);
                    if let Some((ok, msg)) = &self.simple_copy_status {
                        ui.label(
                            RichText::new(msg)
                                .size(12.0)
                                .color(if *ok { palette::GREEN } else { palette::AMBER }),
                        );
                    }
                    ui.add_space(10.0);
                });
            });
    }

    fn render_brief_output_view(
        &mut self,
        ui: &mut egui::Ui,
        brief_text: &str,
        spawn_failure: Option<&SpawnFailure>,
        is_running: bool,
        current_scenario: &str,
        lang: UiLang,
    ) {
        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0_f32, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(16.0, 14.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if brief_text.trim().is_empty() {
                    if let Some(failure) = spawn_failure {
                        ui.add_space(12.0);
                        let body = match lang {
                            UiLang::Zh => format!(
                                "启动失败：{}\nPython：{}\n命令：{}\n脚本：{}\n请确认本机已安装 Python 3.8+ 且脚本路径存在。",
                                failure.err,
                                failure.py_bin,
                                failure.command,
                                failure.script
                            ),
                            UiLang::En => format!(
                                "Launch failed: {}\nPython: {}\nCommand: {}\nScript: {}\nMake sure Python 3.8+ is installed and the script path exists.",
                                failure.err,
                                failure.py_bin,
                                failure.command,
                                failure.script
                            ),
                        };
                        ui.label(
                            RichText::new(body)
                                .monospace()
                                .size(12.0)
                                .color(palette::AMBER),
                        );
                        ui.add_space(12.0);
                        return;
                    }
                    ui.vertical_centered(|ui| {
                        ui.add_space(24.0);
                        ui.label(
                            RichText::new(if is_running {
                                tr(
                                    lang,
                                    "正在调用 ac_brief.py 解算四题型运动学与 4b 3D 靶面遥测简报，请稍候...",
                                    "Running ac_brief.py to generate kinematics & 4b 3D telemetry brief...",
                                )
                            } else {
                                tr(lang, "尚未加载单局简报", "No session brief loaded yet")
                            })
                            .size(15.0)
                            .strong()
                            .color(palette::TEXT_PRIMARY),
                        );
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(match lang {
                                UiLang::Zh => format!(
                                    "点击上方「生成当前场景简报 ({})」即可在界面内直接查看含 4b 节（实机 3D / 回填降级 / 最近参考）的完整中文诊断。",
                                    strip_capture_suffix(current_scenario)
                                ),
                                UiLang::En => format!(
                                    "Click 'Brief for Scenario ({})' above to view the ac_brief.py diagnostics including Section 4b.",
                                    strip_capture_suffix(current_scenario)
                                ),
                            })
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                        );
                        ui.add_space(24.0);
                    });
                    return;
                }

                // 若简报包含 4b 节，先在顶部高亮提炼 4b 节核心卡片（原样透传每一行，不改写口径）
                if let Some(sec_4b) = extract_section_4b(brief_text) {
                    let is_backfill = sec_4b.contains("RawInput 离线回填");
                    let is_ref_mismatch = sec_4b.contains("非本局数据");
                    let border_col = if is_backfill || is_ref_mismatch {
                        palette::AMBER
                    } else {
                        palette::CYAN
                    };
                    egui::Frame::none()
                        .fill(palette::BG_CANVAS)
                        .stroke(Stroke::new(1.2_f32, border_col))
                        .rounding(Rounding::same(10.0))
                        .inner_margin(Margin::symmetric(14.0, 12.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            render_markdown_block(ui, &sec_4b, "coach_brief_4b");
                        });
                    ui.add_space(10.0);
                }

                // 完整简报原文（分节着色、原样透传）
                ui.label(
                    RichText::new(tr(
                        lang,
                        "完整 AI Coach 简报原文（stdout 100% 原样透传）",
                        "Full AI Coach Brief Output (verbatim stdout)",
                    ))
                    .size(12.0)
                    .strong()
                    .color(palette::TEXT_SECONDARY),
                );
                ui.add_space(6.0);

                egui::Frame::none()
                    .fill(palette::BG_CANVAS)
                    .stroke(Stroke::new(1.0_f32, palette::BORDER))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(Margin::symmetric(14.0, 12.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        render_markdown_block(ui, brief_text, "coach_brief_full");
                    });
            });
    }

    fn render_route3_profile_view(&mut self, ui: &mut egui::Ui, output_dir: &Path, lang: UiLang) {
        if matches!(
            self.profile_view,
            ProfileViewState::NoWorkspace | ProfileViewState::MissingFile { .. }
        ) {
            self.reload_profile_and_log(output_dir);
        }

        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0_f32, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(16.0, 14.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "AUTO-ROUTE3 长期 3D 靶面生物力学画像 (player_profile.md)",
                            "AUTO-ROUTE3 Long-Term 3D Profile (player_profile.md)",
                        ))
                        .size(14.0)
                        .strong()
                        .color(palette::GREEN),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button(tr(lang, "重新读取文件", "Reload File"))
                            .clicked()
                        {
                            self.reload_profile_and_log(output_dir);
                        }
                    });
                });
                ui.add_space(8.0);

                let (route3_block, full_profile, placeholder): (
                    Option<String>,
                    Option<String>,
                    Option<String>,
                ) = match &self.profile_view {
                    ProfileViewState::Loaded {
                        route3_block,
                        full,
                    } => (route3_block.clone(), Some(full.clone()), None),
                    ProfileViewState::MissingFile { path } => (
                        None,
                        None,
                        Some(match lang {
                            UiLang::Zh => format!(
                                "尚未读取到玩家画像文件：{}\n请先在「软件设置」点击「生成 / 更新 Agent 引导文件」，或点击「同步 3D 长期记忆 (--sync-memory)」生成。",
                                path
                            ),
                            UiLang::En => format!(
                                "Player profile not found: {}\nOpen Settings and click 'Generate / Update Agent Files', or run 'Sync 3D Memory (--sync-memory)'.",
                                path
                            ),
                        }),
                    ),
                    ProfileViewState::NoWorkspace => (
                        None,
                        None,
                        Some(tr(
                            lang,
                            "尚未配置 AI Coach 工作区，请前往左侧「软件设置」选择保存目录并初始化。",
                            "AI Coach workspace is not configured. Choose a save directory in Settings and initialize it.",
                        )
                        .to_string()),
                    ),
                };

                // 高亮展示 AUTO-ROUTE3 区块
                egui::Frame::none()
                    .fill(palette::BG_CANVAS)
                    .stroke(Stroke::new(1.2_f32, palette::GREEN))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(Margin::symmetric(14.0, 12.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        match route3_block {
                            Some(block) => render_markdown_block(ui, &block, "coach_route3_block"),
                            None => {
                                let text = placeholder.unwrap_or_else(|| {
                                    tr(
                                        lang,
                                        "未在 player_profile.md 中找到 <!-- AUTO-ROUTE3:START --> 区块，请点击上方「同步 3D 长期记忆 (--sync-memory)」生成。",
                                        "No <!-- AUTO-ROUTE3:START --> block found in player_profile.md. Click 'Sync 3D Memory (--sync-memory)' above to generate it.",
                                    )
                                    .to_string()
                                });
                                ui.label(
                                    RichText::new(text)
                                        .size(12.0)
                                        .color(palette::TEXT_SECONDARY),
                                );
                            }
                        }
                    });

                if let Some(full) = full_profile {
                    ui.add_space(12.0);
                    ui.collapsing(
                        RichText::new(tr(
                            lang,
                            "展开查看完整 player_profile.md（含 AUTO-BASELINES 四题型 20 局基线与长期焦点）",
                            "Expand full player_profile.md (incl. AUTO-BASELINES)",
                        ))
                        .size(12.5)
                        .color(palette::CYAN),
                        |ui| {
                            egui::Frame::none()
                                .fill(palette::BG_CANVAS)
                                .stroke(Stroke::new(1.0_f32, palette::BORDER))
                                .rounding(Rounding::same(10.0))
                                .inner_margin(Margin::symmetric(14.0, 12.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    render_markdown_block(ui, &full, "coach_profile_full");
                                });
                        },
                    );
                }
            });
    }

    fn render_reconcile_log_view(&mut self, ui: &mut egui::Ui, output_dir: &Path, lang: UiLang) {
        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0_f32, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(16.0, 14.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "后台守护进程对账日志 (output/telemetry_reconcile.log)",
                            "Background Reconcile Log (output/telemetry_reconcile.log)",
                        ))
                        .size(14.0)
                        .strong()
                        .color(palette::GOLD),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button(tr(lang, "刷新日志", "Refresh Log"))
                            .clicked()
                        {
                            self.reload_profile_and_log(output_dir);
                        }
                    });
                });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "说明：记录计数器重置、Bot 断流/恢复、.perf 到达、stash/ring 帧窗决策与开火数对账偏差。",
                        "Note: Records counter resets, bot dropouts, .perf arrivals, stash/ring decisions, and shot reconciliation.",
                    ))
                    .size(11.5)
                    .color(palette::TEXT_SECONDARY),
                );
                ui.add_space(6.0);

                egui::Frame::none()
                    .fill(palette::BG_CANVAS)
                    .stroke(Stroke::new(1.0_f32, palette::BORDER))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(Margin::symmetric(14.0, 12.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        match &self.reconcile_log {
                            ReconcileLogState::Loaded {
                                path,
                                shown,
                                total,
                                body,
                            } => {
                                ui.label(
                                    RichText::new(match lang {
                                        UiLang::Zh => format!(
                                            "# 日志文件: {} (显示最近 {} / {} 行)",
                                            path, shown, total
                                        ),
                                        UiLang::En => format!(
                                            "# Log file: {} (showing latest {} / {} lines)",
                                            path, shown, total
                                        ),
                                    })
                                    .size(11.5)
                                    .strong()
                                    .color(palette::CYAN),
                                );
                                ScrollArea::horizontal()
                                    .id_source("coach_reconcile_log")
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        ui.vertical(|ui| {
                                            for line in body.lines() {
                                                let col = if line.contains("偏差告警")
                                                    || line.contains("断流")
                                                {
                                                    palette::AMBER
                                                } else if line.contains("导出完成")
                                                    || line.contains("直接匹配")
                                                {
                                                    palette::GREEN
                                                } else if line.starts_with('#') {
                                                    palette::CYAN
                                                } else {
                                                    palette::TEXT_PRIMARY
                                                };
                                                ui.label(
                                                    RichText::new(line)
                                                        .monospace()
                                                        .size(11.5)
                                                        .color(col),
                                                );
                                            }
                                        });
                                    });
                            }
                            ReconcileLogState::Missing => {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "暂无 telemetry_reconcile.log 对账诊断日志（完成至少一局实机采集后自动生成）。",
                                        "No telemetry_reconcile.log yet. It is generated after at least one live capture.",
                                    ))
                                    .size(12.0)
                                    .color(palette::TEXT_SECONDARY),
                                );
                            }
                        }
                    });
            });
    }
}

/// 从 `player_profile.md` 提取 `<!-- AUTO-ROUTE3:START -->` 到 `<!-- AUTO-ROUTE3:END -->` 区块。
///
/// 返回 `None` 表示文件缺少起始标记（调用方按当前语言给出本地化提示），
/// 起始标记存在但缺少结束标记时返回其后的全部内容。
pub fn extract_auto_route3_block(md: &str) -> Option<String> {
    let start_tag = "<!-- AUTO-ROUTE3:START -->";
    let end_tag = "<!-- AUTO-ROUTE3:END -->";
    let s_idx = md.find(start_tag)?;
    let after_start = &md[s_idx + start_tag.len()..];
    if let Some(e_idx) = after_start.find(end_tag) {
        Some(after_start[..e_idx].trim().to_string())
    } else {
        Some(after_start.trim().to_string())
    }
}

/// 从 `ac_brief.py` 输出中提取 `## 4b.` 小节（直到下一个 `## ` 标题前）
fn extract_section_4b(brief: &str) -> Option<String> {
    let mut in_4b = false;
    let mut lines = Vec::new();
    for line in brief.lines() {
        if line.starts_with("## 4b.") {
            in_4b = true;
            lines.push(line);
            continue;
        }
        if in_4b {
            if line.starts_with("## ") {
                break;
            }
            lines.push(line);
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

fn strip_capture_suffix(scen: &str) -> String {
    scen.replace("(Live Capture)", "").trim().to_string()
}

/// 渲染 Markdown 文本块：连续 `|` 表格行整体放入一个横向滚动区，
/// 避免宽表被面板右侧挤压成不可读的窄列；普通段落仍按可用宽度自动换行。
fn render_markdown_block(ui: &mut egui::Ui, text: &str, id: &'static str) {
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim_start().starts_with('|') {
            let start = i;
            while i < lines.len() && lines[i].trim_start().starts_with('|') {
                i += 1;
            }
            ScrollArea::horizontal()
                .id_source((id, start))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        for line in &lines[start..i] {
                            render_markdown_line(ui, line);
                        }
                    });
                });
        } else {
            render_markdown_line(ui, lines[i]);
            i += 1;
        }
    }
}

/// 轻量级 Markdown 行着色渲染（保持原始文本 100% 不变，增强标题/表格/警示可读性）
fn render_markdown_line(ui: &mut egui::Ui, line: &str) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        ui.add_space(4.0);
        return;
    }
    if trimmed.starts_with("# ") {
        ui.label(RichText::new(line).size(15.5).strong().color(palette::CYAN));
    } else if trimmed.starts_with("## ") {
        ui.add_space(4.0);
        ui.label(RichText::new(line).size(13.8).strong().color(palette::GOLD));
    } else if trimmed.starts_with("### ") {
        ui.add_space(2.0);
        ui.label(RichText::new(line).size(12.8).strong().color(palette::TEAL));
    } else if trimmed.starts_with('|') {
        let is_header = trimmed.contains("场景")
            || trimmed.contains("指标")
            || trimmed.contains("区间")
            || trimmed.contains("序号");
        ui.label(
            RichText::new(line)
                .monospace()
                .size(11.5)
                .color(if is_header {
                    palette::CYAN
                } else {
                    palette::TEXT_PRIMARY
                }),
        );
    } else if trimmed.contains("RawInput 离线回填")
        || trimmed.contains("非本局数据")
        || trimmed.contains("警告")
    {
        ui.label(
            RichText::new(line)
                .size(12.0)
                .strong()
                .color(palette::AMBER),
        );
    } else if trimmed.contains("实机 3D 遥测") {
        ui.label(
            RichText::new(line)
                .size(12.0)
                .strong()
                .color(palette::GREEN),
        );
    } else {
        ui.label(RichText::new(line).size(12.0).color(palette::TEXT_PRIMARY));
    }
}

/// 找到 `sessions_dir` 下最近写入的单局 JSON（排除 `.replay.json` 侧车）。
fn latest_session_json_path(sessions_dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(sessions_dir).ok()?;
    entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .map(|ext| ext.eq_ignore_ascii_case("json"))
                .unwrap_or(false)
        })
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            !name.contains(".replay.") && !name.starts_with("aggregate")
        })
        .max_by_key(|p| {
            p.metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        })
}

/// 组装「数据 + 提示词」，供简洁模式下直接粘贴给网页大模型。
///
/// 返回 `(payload, 是否包含单局数据)`；未找到单局 JSON 时仍会返回提示词骨架。
fn build_web_prompt(sessions_dir: &Path, scenario: &str, lang: UiLang) -> (String, bool) {
    let mut out = String::new();
    out.push_str(tr(
        lang,
        "你是一名专业的 KovaaK's 瞄准教练。请阅读下面这一局遥测 JSON，输出：\n1) 最关键的 3 个问题；\n2) 每个问题对应的数据证据；\n3) 下一次训练的具体练习建议。\n",
        "You are a professional KovaaK's aim coach. Read the telemetry JSON below and output:\n1) the 3 most important issues;\n2) the data evidence for each issue;\n3) concrete practice advice for the next session.\n",
    ));
    if !scenario.trim().is_empty() {
        out.push_str(&format!("\nScenario: {}\n", scenario.trim()));
    }
    match latest_session_json_path(sessions_dir)
        .and_then(|p| fs::read_to_string(&p).ok().map(|body| (p, body)))
    {
        Some((path, body)) => {
            out.push_str(&format!(
                "\nSession JSON: {}\n```json\n{}\n```\n",
                path.display(),
                body
            ));
            (out, true)
        }
        None => {
            out.push_str(tr(
                lang,
                "\n（未找到可用的单局 JSON。请先在软件中完成一局训练，或在「软件设置」确认对局数据保存目录。）\n",
                "\n(No usable session JSON found. Finish a run first, or verify the session data folder in Settings.)\n",
            ));
            (out, false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 判定字符串是否包含 CJK 统一表意文字（用于校验英文模式不得残留中文）
    fn contains_cjk(text: &str) -> bool {
        text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    }

    /// `JobStatusKind::Ready` 在中英文下必须输出不同文案，且英文模式不含任何中文字符。
    #[test]
    fn test_job_status_ready_is_bilingual_and_ascii_in_english() {
        let en = JobStatusKind::Ready.format_message(UiLang::En);
        let zh = JobStatusKind::Ready.format_message(UiLang::Zh);
        assert_ne!(en, zh, "Ready 状态的中英文文案必须互异");
        assert!(
            !contains_cjk(&en),
            "英文模式的 Ready 状态不得含中文字符：{}",
            en
        );
        assert!(!en.is_empty());
    }

    /// 其余状态基类型同样必须在英文模式下零中文残留。
    #[test]
    fn test_all_job_status_kinds_english_have_no_cjk() {
        for kind in [
            JobStatusKind::Ready,
            JobStatusKind::Running,
            JobStatusKind::Success,
            JobStatusKind::ScriptMissing,
            JobStatusKind::ExitCodeInvalid,
            JobStatusKind::SpawnFailed,
        ] {
            let en = kind.format_message(UiLang::En);
            assert!(!contains_cjk(&en), "{:?} 的英文文案含中文：{}", kind, en);
        }
    }

    /// `JobStatus::format_message` 在切换语言后应重新生成对应语言（历史状态不残留旧语言）。
    #[test]
    fn test_job_status_detail_is_relocalized_per_language() {
        let status = JobStatus::new(JobStatusKind::Success, "py ac_brief.py --last 1");
        let zh = status.format_message(UiLang::Zh);
        let en = status.format_message(UiLang::En);
        assert_ne!(zh, en);
        assert!(!contains_cjk(&en));
        assert!(en.contains("py ac_brief.py --last 1"));
    }

    /// 缺少 `AUTO-ROUTE3` 标记时返回 `None`；正常包含标记时返回区块正文。
    #[test]
    fn test_extract_auto_route3_block_missing_and_present() {
        assert!(
            extract_auto_route3_block("# 玩家画像\n没有任何标记\n").is_none(),
            "缺少 AUTO-ROUTE3:START 标记必须返回 None"
        );

        let md = "# 玩家画像\n<!-- AUTO-ROUTE3:START -->\n- 3D 基线: Gain 1.10\n<!-- AUTO-ROUTE3:END -->\n尾部说明";
        assert_eq!(
            extract_auto_route3_block(md).as_deref(),
            Some("- 3D 基线: Gain 1.10")
        );

        // 有起始标记但缺少结束标记时，返回其后的全部内容
        let truncated = "<!-- AUTO-ROUTE3:START -->\n- 3D 基线: 半截";
        assert_eq!(
            extract_auto_route3_block(truncated).as_deref(),
            Some("- 3D 基线: 半截")
        );
    }
}
