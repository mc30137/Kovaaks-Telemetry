//! AI Coach 简报内嵌面板、长期 3D 画像读取与对账诊断日志视图 (`src/gui/coach_panel.rs`)。
//!
//! 职责：
//! 1. 通过后台工作线程调用当前数据保存目录下的 `AI Coach/ac_brief.py`
//!    （强制 `PYTHONIOENCODING=utf-8` 并注入 `KOVAAKS_ROUTE3_SESSIONS_DIR` / `KOVAAKS_GAME_DIR`），
//!    支持按当前场景生成最新简报、分析最新未读局或刷新长期 3D 记忆画像（`--sync-memory`）。
//! 2. 原样展示 `ac_brief.py` 输出的 Markdown 简报。
//! 3. 直接读取当前工作区 `AI Coach/memory/player_profile.md` 并提取 `AUTO-ROUTE3` 长期 3D 画像块。
//! 4. 读取当前保存目录下的 `telemetry_reconcile.log` 对账状态跳变日志。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use eframe::egui::{self, Align, Layout, Margin, RichText, Rounding, Stroke, Vec2};

use crate::gui::i18n::{tr, UiLang};
use crate::gui::settings::{ai_coach_dir_for_save_dir, sessions_dir_for_save_dir};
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

#[derive(Debug, Clone, Default)]
struct AsyncJobState {
    running: bool,
    last_command: String,
    brief_output: String,
    status_message: String,
    is_error: bool,
    needs_profile_reload: bool,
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
    cached_profile_full: String,
    cached_profile_route3_block: String,
    cached_reconcile_log: String,
    last_loaded_scenario: String,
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
                status_message: "就绪：点击上方按钮可针对当前场景实时生成 AI Coach 诊断简报或同步 3D 记忆画像。"
                    .to_string(),
                is_error: false,
                needs_profile_reload: false,
            })),
            cached_profile_full: String::new(),
            cached_profile_route3_block: String::new(),
            cached_reconcile_log: String::new(),
            last_loaded_scenario: String::new(),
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
        let prof_path = Path::new(&self.profile_path);
        if !self.profile_path.is_empty() {
            if let Ok(raw) = fs::read_to_string(prof_path) {
                self.cached_profile_route3_block = extract_auto_route3_block(&raw);
                self.cached_profile_full = raw;
            } else {
                self.cached_profile_route3_block = format!(
                    "尚未读取到玩家画像文件：{}\n请先在「软件设置」点击「生成 / 更新 Agent 引导文件」，或点击「同步 3D 记忆 (--sync-memory)」生成。",
                    self.profile_path
                );
                self.cached_profile_full.clear();
            }
        } else {
            self.cached_profile_route3_block =
                "尚未配置 AI Coach 工作区，请前往左侧「软件设置」选择保存目录并初始化。".to_string();
            self.cached_profile_full.clear();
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
        if let Some((path_str, content)) = loaded_log {
            let lines: Vec<&str> = content.lines().collect();
            let start = lines.len().saturating_sub(200);
            self.cached_reconcile_log = format!(
                "# 日志文件: {} (显示最近 {} / {} 行)\n\n{}",
                path_str,
                lines.len() - start,
                lines.len(),
                lines[start..].join("\n")
            );
        } else {
            self.cached_reconcile_log =
                "暂无 telemetry_reconcile.log 对账诊断日志（完成至少一局实机采集后自动生成）。"
                    .to_string();
        }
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
                guard.is_error = true;
                guard.status_message = format!(
                    "未找到 AI Coach 脚本：{}，请前往「软件设置」点击「生成 / 更新 Agent 引导文件」。",
                    script
                );
            }
            return;
        }

        let cmd_preview = format!("py \"{}\" {}", script, args.join(" "));
        if let Ok(mut guard) = job_arc.lock() {
            guard.running = true;
            guard.last_command = cmd_preview.clone();
            guard.status_message = format!("正在后台执行：{} ...", cmd_preview);
            guard.is_error = false;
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
                            guard.is_error = !ok;
                            guard.needs_profile_reload = true;
                            guard.status_message = if ok {
                                format!("执行成功 ({})", cmd_preview)
                            } else {
                                format!(
                                    "脚本退出码异常 ({:?})：请查看下方输出详情",
                                    out.status.code()
                                )
                            };
                        }
                    }
                    Err(err) => {
                        if let Ok(mut guard) = job_arc.lock() {
                            guard.running = false;
                            guard.is_error = true;
                            guard.status_message =
                                format!("无法启动 Python 子进程 ({}): {}", py_bin, err);
                            guard.brief_output = format!(
                                "启动失败：{}\n命令：{}\n请确认本机已安装 Python 3.8+ 且路径 \"{}\" 存在。",
                                err, cmd_preview, script
                            );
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
    ) {
        let output_dir = sessions_dir.parent().unwrap_or(sessions_dir).to_path_buf();

        // 若用户切换了左侧场景且当前还没有生成过任何简报，提示当前绑定的场景名
        if self.last_loaded_scenario != current_scenario && !current_scenario.is_empty() {
            self.last_loaded_scenario = current_scenario.to_string();
        }

        let (is_running, status_msg, is_err, last_cmd, brief_text, should_reload_profile) = {
            match self.job.lock() {
                Ok(mut g) => {
                    let reload = g.needs_profile_reload;
                    g.needs_profile_reload = false;
                    (
                        g.running,
                        g.status_message.clone(),
                        g.is_error,
                        g.last_command.clone(),
                        g.brief_output.clone(),
                        reload,
                    )
                }
                Err(_) => (false, String::new(), false, String::new(), String::new(), false),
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
                            (CoachSubView::BriefOutput, tr(lang, "单局教练简报", "Session Brief")),
                            (CoachSubView::Route3Profile, tr(lang, "长期 3D 画像", "3D Profile")),
                            (CoachSubView::ReconcileLog, tr(lang, "采集对账日志", "Reconcile Log")),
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
                        tr(lang, "不改写已读状态 (--no-mark)", "Don't Mark Read (--no-mark)"),
                    );
                });

                ui.add_space(6.0);
                // 状态提示栏
                ui.horizontal(|ui| {
                    let st_color = if is_running {
                        palette::AMBER
                    } else if is_err {
                        palette::RED
                    } else {
                        palette::GREEN
                    };
                    ui.label(RichText::new("●").color(st_color));
                    ui.label(RichText::new(&status_msg).size(11.5).color(st_color));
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
                self.render_brief_output_view(ui, &brief_text, is_running, current_scenario, lang);
            }
            CoachSubView::Route3Profile => {
                self.render_route3_profile_view(ui, &output_dir, lang);
            }
            CoachSubView::ReconcileLog => {
                self.render_reconcile_log_view(ui, &output_dir, lang);
            }
        }
    }

    fn render_brief_output_view(
        &mut self,
        ui: &mut egui::Ui,
        brief_text: &str,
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
                            for line in sec_4b.lines() {
                                render_markdown_line(ui, line);
                            }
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
                        for line in brief_text.lines() {
                            render_markdown_line(ui, line);
                        }
                    });
            });
    }

    fn render_route3_profile_view(
        &mut self,
        ui: &mut egui::Ui,
        output_dir: &Path,
        lang: UiLang,
    ) {
        if self.cached_profile_route3_block.is_empty() {
            self.reload_profile_and_log(output_dir);
        }

        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0_f32, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(16.0, 14.0))
            .show(ui, |ui| {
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

                // 高亮展示 AUTO-ROUTE3 区块
                egui::Frame::none()
                    .fill(palette::BG_CANVAS)
                    .stroke(Stroke::new(1.2_f32, palette::GREEN))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(Margin::symmetric(14.0, 12.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for line in self.cached_profile_route3_block.lines() {
                            render_markdown_line(ui, line);
                        }
                    });

                if !self.cached_profile_full.is_empty() {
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
                                    for line in self.cached_profile_full.lines() {
                                        render_markdown_line(ui, line);
                                    }
                                });
                        },
                    );
                }
            });
    }

    fn render_reconcile_log_view(
        &mut self,
        ui: &mut egui::Ui,
        output_dir: &Path,
        lang: UiLang,
    ) {
        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0_f32, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(16.0, 14.0))
            .show(ui, |ui| {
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
                        for line in self.cached_reconcile_log.lines() {
                            let col = if line.contains("偏差告警") || line.contains("断流") {
                                palette::AMBER
                            } else if line.contains("导出完成") || line.contains("直接匹配") {
                                palette::GREEN
                            } else if line.starts_with('#') {
                                palette::CYAN
                            } else {
                                palette::TEXT_PRIMARY
                            };
                            ui.label(RichText::new(line).monospace().size(11.5).color(col));
                        }
                    });
            });
    }
}

/// 从 `player_profile.md` 提取 `<!-- AUTO-ROUTE3:START -->` 到 `<!-- AUTO-ROUTE3:END -->` 区块
pub fn extract_auto_route3_block(md: &str) -> String {
    let start_tag = "<!-- AUTO-ROUTE3:START -->";
    let end_tag = "<!-- AUTO-ROUTE3:END -->";
    if let Some(s_idx) = md.find(start_tag) {
        let after_start = &md[s_idx + start_tag.len()..];
        if let Some(e_idx) = after_start.find(end_tag) {
            return after_start[..e_idx].trim().to_string();
        }
        return after_start.trim().to_string();
    }
    "未在 player_profile.md 中找到 <!-- AUTO-ROUTE3:START --> 区块，请点击上方「🔄 同步 3D 长期记忆 (--sync-memory)」生成。".to_string()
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

/// 轻量级 Markdown 行着色渲染（保持原始文本 100% 不变，增强标题/表格/警示可读性）
fn render_markdown_line(ui: &mut egui::Ui, line: &str) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        ui.add_space(4.0);
        return;
    }
    if trimmed.starts_with("# ") {
        ui.label(
            RichText::new(line)
                .size(15.5)
                .strong()
                .color(palette::CYAN),
        );
    } else if trimmed.starts_with("## ") {
        ui.add_space(4.0);
        ui.label(
            RichText::new(line)
                .size(13.8)
                .strong()
                .color(palette::GOLD),
        );
    } else if trimmed.starts_with("### ") {
        ui.add_space(2.0);
        ui.label(
            RichText::new(line)
                .size(12.8)
                .strong()
                .color(palette::TEAL),
        );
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
        ui.label(
            RichText::new(line)
                .size(12.0)
                .color(palette::TEXT_PRIMARY),
        );
    }
}