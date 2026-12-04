//! 第 7 个标签页 —— 2D/3D 双模轻量化遥测回放（`src/gui/replay_panel.rs`）。
//!
//! # 核心特性（Task G + Task K 升级版）
//! - **CS2 Demo 风格时间轴**：底部 86px 进度台，显示 `MM:SS.dd / MM:SS.dd` 百分秒时间戳与 `Tick #cur / #total`、
//!   自适应主/副时间刻度尺、鼠标悬停垂直游标与浮动预览时间胶囊，以及 Kill/Miss/Hit 三层战斗标记；
//! - **3D KovaaK's 场景背景与配色同步**：绘制具有深度透视与近平面裁剪的四壁/地面/天花板及 100cm 标准瓷砖网格，
//!   默认同步用户本机 KovaaK's 配置文件配色（`PrimaryUserSettings.json` / `Palette.ini`），同时支持单独开启自定义墙/地/天空颜色选择器；
//! - **Aimlabs 风格连续 RGB 渐变准心轨迹**：支持「速度五段连续平滑渐变（蓝青→翠绿→明黄→橙红→品红）」与
//!   「时间彩虹连续渐变」双模式，叠加时间衰减透明度与彗星线宽锥化；
//! - **准心 → 下一击杀目标引导线**：在 3D 视口与 2D 靶面微距中绘制连接准心与下一个即将被击杀目标的引导虚线、
//!   目标锁定外框及实时角度距离 `Δθ°`，用户可在工具栏一键开启或关闭。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{
    self, Align2, Color32, FontId, Margin, Pos2, Rect, RichText, Rounding, Sense, Stroke, Vec2,
};

use crate::collector::sensitivity::{detect_kovaaks_palette, DetectedKovaaksPalette};
use crate::gui::app::{TabSharedContext, TelemetryTab};
use crate::gui::data::format_timestamp_short;
use crate::gui::i18n::{tr, UiLang};
use crate::gui::replay_math::{
    angular_speed_deg_s, collider_half_extent_cm, direction_from_pitch_yaw,
    project_direction_to_screen, project_ray_to_target_plane, project_world_polygon_clipped,
    project_world_segment_clipped, project_world_to_screen, sightline_angle_to_target_deg,
    InterpolatedFrame, ReplaySequence, RoomBoundsCm,
};
use crate::gui::theme::{palette, RichTextExt};
use crate::gui::widgets::{draw_dashed_circle, draw_dashed_line};
use crate::types::{replay_collider_kind, AiCoachSessionReport, ReplayTargetMeta};

// ============================================================================
// 常量：Aimlabs 渐变锚点、事件颜色与时间轴度量
// ============================================================================

/// Aimlabs 速度渐变五段色标（0°/s → 35°/s → 110°/s → 260°/s → ≥480°/s）
const AIMLABS_SPEED_SLOW: Color32 = Color32::from_rgb(56, 189, 248); // 冷静冰蓝 (<15°/s)
const AIMLABS_SPEED_TRACK: Color32 = Color32::from_rgb(52, 211, 153); // 稳定跟枪翠绿 (~45°/s)
const AIMLABS_SPEED_MICRO: Color32 = Color32::from_rgb(250, 204, 21); // 微调明黄 (~110°/s)
const AIMLABS_SPEED_FLICK: Color32 = Color32::from_rgb(251, 113, 36); // 高速甩枪琥珀橙 (~260°/s)
const AIMLABS_SPEED_BURST: Color32 = Color32::from_rgb(244, 63, 140); // 极限爆发霓虹品红 (≥460°/s)

const EVENT_HIT: Color32 = Color32::from_rgb(34, 197, 94);
const EVENT_MISS: Color32 = Color32::from_rgb(244, 63, 94);
const EVENT_KILL: Color32 = Color32::from_rgb(245, 158, 11);

/// 准心到下一击杀目标引导线配色（亮青金渐变）
const GUIDE_LINE_COLOR: Color32 = Color32::from_rgb(45, 212, 191);
const GUIDE_KILL_LOCK_COLOR: Color32 = Color32::from_rgb(251, 191, 36);

/// 目标主体默认填充（暖红）
const TARGET_FILL: Color32 = Color32::from_rgba_premultiplied(80, 29, 30, 168);
const TARGET_STROKE: Color32 = Color32::from_rgb(248, 113, 113);

const TOOLBAR_HEIGHT: f32 = 60.0;
const TIMELINE_HEIGHT: f32 = 88.0;
const TIMELINE_SCRUB_AREA_H: f32 = 44.0;

const SPEED_STEPS: [f32; 4] = [0.25, 0.5, 1.0, 2.0];
const TRAIL_STEPS: [f32; 3] = [180.0, 320.0, 550.0];
const FOV_STEPS: [f32; 3] = [90.0, 103.0, 120.0];

// 事件类型（与 `src/replay_recorder.rs` 的写入约定一致）
const KIND_MISS: u8 = 0;
const KIND_HIT: u8 = 1;
const KIND_KILL: u8 = 2;

/// 空枪跳转的提前量：停在空枪发生前 350 ms，便于看清甩枪末段
const MISS_LEAD_MS: f32 = 350.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplayViewMode {
    /// 3D 第一人称视口
    Fpv,
    /// 2D 靶面微距
    TargetPlane,
}

/// 准心移动轨迹渐变着色模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrailGradientMode {
    /// Aimlabs 经典角速度连续渐变（慢→快：蓝→绿→黄→橙→品红）
    VelocityGradient,
    /// Aimlabs 时间彩虹渐变（尾端→准心：深紫→青蓝→翠绿→暖金）
    TimeRainbow,
}

/// 3D 回放背景配色来源
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgColorSource {
    /// 默认与用户本机 KovaaK's 场景颜色保持一致
    KovaaksSync,
    /// 用户单独设置自定义颜色
    CustomColor,
}

/// 3D 视口渲染配置快照
#[derive(Debug, Clone, Copy)]
struct FpvVisualConfig {
    show_room_scene: bool,
    wall_rgb: [u8; 3],
    floor_rgb: [u8; 3],
    sky_rgb: [u8; 3],
    target_override_rgb: Option<[u8; 3]>,
    trail_mode: TrailGradientMode,
    show_next_kill_line: bool,
}

// ============================================================================
// 标签页状态
// ============================================================================

pub(crate) struct ReplayTab {
    mode: ReplayViewMode,
    playing: bool,
    /// `SPEED_STEPS` 索引
    speed_idx: usize,
    /// `TRAIL_STEPS` 索引（尾迹窗口）
    trail_idx: usize,
    /// `FOV_STEPS` 索引
    fov_idx: usize,
    playhead_ms: f32,
    /// 当前缓存对应的对局路径（切换对局时重置播放头）
    last_session: Option<std::path::PathBuf>,
    /// 是否显示「准心 → 下一个击杀目标」引导连线（用户可自主开启/关闭）
    pub(crate) show_next_kill_line: bool,
    /// 是否显示 3D 场景房间背景（四壁 + 地板 + 100cm 瓷砖网格）
    pub(crate) show_room_scene: bool,
    /// 准心轨迹渐变模式
    pub(crate) trail_mode: TrailGradientMode,
    /// 背景颜色来源（默认同步 KovaaK's 配色 vs 单独自定义）
    pub(crate) bg_source: BgColorSource,
    /// 从本机 KovaaK's 自动探测到的场景配色
    pub(crate) kovaaks_palette: DetectedKovaaksPalette,
    /// 用户单独设置的自定义墙面颜色
    pub(crate) custom_wall_rgb: [u8; 3],
    /// 用户单独设置的自定义地板颜色
    pub(crate) custom_floor_rgb: [u8; 3],
    /// 用户单独设置的自定义天空/深景底色
    pub(crate) custom_sky_rgb: [u8; 3],
    /// 是否开启「当前对局 vs 对比基准」双局并排同步回放
    pub(crate) compare_sync_enabled: bool,
}

impl ReplayTab {
    pub(crate) fn new() -> Self {
        let kv_pal = detect_kovaaks_palette(None);
        Self {
            mode: ReplayViewMode::Fpv,
            playing: false,
            speed_idx: 2, // 1.0x
            trail_idx: 1, // 320ms
            fov_idx: 1,   // 103°
            playhead_ms: 0.0,
            last_session: None,
            show_next_kill_line: true,
            show_room_scene: true,
            trail_mode: TrailGradientMode::VelocityGradient,
            bg_source: BgColorSource::KovaaksSync,
            custom_wall_rgb: kv_pal.wall_rgb,
            custom_floor_rgb: kv_pal.floor_rgb,
            custom_sky_rgb: kv_pal.sky_rgb,
            kovaaks_palette: kv_pal,
            compare_sync_enabled: false,
        }
    }

    /// 从 `AppSettings` 与游戏目录初始化回放视觉偏好（启动或切换游戏目录时调用）
    pub(crate) fn apply_settings(
        &mut self,
        settings: &crate::gui::settings::AppSettings,
        game_dir: Option<&std::path::Path>,
    ) {
        self.kovaaks_palette = detect_kovaaks_palette(game_dir);
        self.show_next_kill_line = !settings.replay_hide_next_kill_line;
        self.show_room_scene = !settings.replay_hide_room_grid;
        self.trail_mode = if settings.replay_trail_color_mode.eq_ignore_ascii_case("time") {
            TrailGradientMode::TimeRainbow
        } else {
            TrailGradientMode::VelocityGradient
        };
        self.bg_source = if settings.replay_bg_color_mode.eq_ignore_ascii_case("custom") {
            BgColorSource::CustomColor
        } else {
            BgColorSource::KovaaksSync
        };
        self.custom_wall_rgb = settings
            .replay_custom_wall_rgb
            .unwrap_or(self.kovaaks_palette.wall_rgb);
        self.custom_floor_rgb = settings
            .replay_custom_floor_rgb
            .unwrap_or(self.kovaaks_palette.floor_rgb);
        self.custom_sky_rgb = settings
            .replay_custom_sky_rgb
            .unwrap_or(self.kovaaks_palette.sky_rgb);
    }

    /// 将当前回放面板内的用户视觉开关同步写回 `AppSettings`（若发生变化则返回 `true` 以便落盘）
    pub(crate) fn sync_to_settings(&self, settings: &mut crate::gui::settings::AppSettings) -> bool {
        let hide_line = !self.show_next_kill_line;
        let hide_room = !self.show_room_scene;
        let trail_str = match self.trail_mode {
            TrailGradientMode::VelocityGradient => "speed",
            TrailGradientMode::TimeRainbow => "time",
        };
        let bg_str = match self.bg_source {
            BgColorSource::KovaaksSync => "kovaaks",
            BgColorSource::CustomColor => "custom",
        };
        let mut changed = false;
        if settings.replay_hide_next_kill_line != hide_line {
            settings.replay_hide_next_kill_line = hide_line;
            changed = true;
        }
        if settings.replay_hide_room_grid != hide_room {
            settings.replay_hide_room_grid = hide_room;
            changed = true;
        }
        if settings.replay_trail_color_mode != trail_str {
            settings.replay_trail_color_mode = trail_str.to_string();
            changed = true;
        }
        if settings.replay_bg_color_mode != bg_str {
            settings.replay_bg_color_mode = bg_str.to_string();
            changed = true;
        }
        if self.bg_source == BgColorSource::CustomColor {
            if settings.replay_custom_wall_rgb != Some(self.custom_wall_rgb) {
                settings.replay_custom_wall_rgb = Some(self.custom_wall_rgb);
                changed = true;
            }
            if settings.replay_custom_floor_rgb != Some(self.custom_floor_rgb) {
                settings.replay_custom_floor_rgb = Some(self.custom_floor_rgb);
                changed = true;
            }
            if settings.replay_custom_sky_rgb != Some(self.custom_sky_rgb) {
                settings.replay_custom_sky_rgb = Some(self.custom_sky_rgb);
                changed = true;
            }
        }
        changed
    }

    #[inline]
    fn visual_config(&self) -> FpvVisualConfig {
        let (wall_rgb, floor_rgb, sky_rgb, target_override_rgb) = match self.bg_source {
            BgColorSource::KovaaksSync => (
                self.kovaaks_palette.wall_rgb,
                self.kovaaks_palette.floor_rgb,
                self.kovaaks_palette.sky_rgb,
                self.kovaaks_palette.target_rgb,
            ),
            BgColorSource::CustomColor => (
                self.custom_wall_rgb,
                self.custom_floor_rgb,
                self.custom_sky_rgb,
                None,
            ),
        };
        FpvVisualConfig {
            show_room_scene: self.show_room_scene,
            wall_rgb,
            floor_rgb,
            sky_rgb,
            target_override_rgb,
            trail_mode: self.trail_mode,
            show_next_kill_line: self.show_next_kill_line,
        }
    }

    #[inline]
    fn speed(&self) -> f32 {
        SPEED_STEPS[self.speed_idx.min(SPEED_STEPS.len() - 1)]
    }

    #[inline]
    fn trail_ms(&self) -> f32 {
        TRAIL_STEPS[self.trail_idx.min(TRAIL_STEPS.len() - 1)]
    }

    #[inline]
    fn hfov(&self) -> f32 {
        FOV_STEPS[self.fov_idx.min(FOV_STEPS.len() - 1)]
    }

    /// 对局切换时复位播放状态，避免沿用上一局的播放头
    fn sync_session(&mut self, dur_ms: f32, path: Option<&std::path::Path>) {
        if self.last_session.as_deref() != path {
            self.last_session = path.map(|p| p.to_path_buf());
            self.playhead_ms = 0.0;
            self.playing = false;
        }
        self.playhead_ms = self.playhead_ms.clamp(0.0, dur_ms.max(0.0));
    }

    fn toggle_play(&mut self, dur_ms: f32) {
        if self.playing {
            self.playing = false;
        } else {
            if self.playhead_ms >= dur_ms - 1.0 {
                self.playhead_ms = 0.0;
            }
            self.playing = true;
        }
    }

    /// 跳到指定类型事件（`forward=false` 取之前最近一处）
    fn jump_to_event(
        &mut self,
        seq: &ReplaySequence,
        kind: u8,
        forward: bool,
        lead_ms: f32,
        force_slow: bool,
    ) {
        let mut best: Option<u32> = None;
        for e in &seq.events {
            if e.event_kind != kind {
                continue;
            }
            let t = e.t_offset_ms as f32;
            if forward {
                if t >= self.playhead_ms + 1.0 {
                    best = Some(best.map_or(e.t_offset_ms, |b| b.min(e.t_offset_ms)));
                }
            } else if t <= self.playhead_ms - 1.0 {
                best = Some(best.map_or(e.t_offset_ms, |b| b.max(e.t_offset_ms)));
            }
        }
        let Some(t) = best else {
            return;
        };
        self.playhead_ms = (t as f32 - lead_ms).max(0.0);
        if force_slow {
            self.speed_idx = 0;
        }
        self.playing = true;
    }

    fn handle_keyboard_shortcuts(&mut self, ui: &egui::Ui, step_ms: f32, dur_ms: f32) {
        if ui.ctx().wants_keyboard_input() {
            return;
        }
        let step = step_ms.max(1.0);
        let dur = dur_ms.max(0.0);
        ui.input(|i| {
            if i.key_pressed(egui::Key::Space) {
                self.toggle_play(dur);
            }
            let mult = if i.modifiers.shift { 10.0 } else { 1.0 };
            if i.key_pressed(egui::Key::ArrowLeft) {
                self.playing = false;
                self.playhead_ms = (self.playhead_ms - step * mult).clamp(0.0, dur);
            }
            if i.key_pressed(egui::Key::ArrowRight) {
                self.playing = false;
                self.playhead_ms = (self.playhead_ms + step * mult).clamp(0.0, dur);
            }
        });
    }

    fn advance(&mut self, ui: &egui::Ui, dur_ms: f32) {
        if !self.playing {
            return;
        }
        let dt = ui.input(|i| i.stable_dt).min(0.05);
        self.playhead_ms += dt * 1000.0 * self.speed();
        let dur = dur_ms.max(0.0);
        if self.playhead_ms >= dur {
            self.playhead_ms = dur;
            self.playing = false;
        }
        ui.ctx().request_repaint();
    }
}

/// 将毫秒数格式化为 CS2 Demo 进度条风格的时间字符串 `MM:SS.dd`（百分之一秒精度）。
pub fn format_cs2_time_ms(ms: f32) -> String {
    let clamped = ms.max(0.0).round() as u64;
    let total_secs = clamped / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    let centis = (clamped % 1000) / 10;
    format!("{:02}:{:02}.{:02}", mins, secs, centis)
}

/// 将毫秒数格式化为刻度尺短时间标签 `M:SS`（用于底部时间轴刻度尺）。
fn format_ruler_tick_sec(sec: u32) -> String {
    let m = sec / 60;
    let s = sec % 60;
    format!("{}:{:02}", m, s)
}

// ============================================================================
// TelemetryTab 实现
// ============================================================================

impl TelemetryTab for ReplayTab {
    fn name(&self) -> &'static str {
        "Replay"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let lang = ctx_state.lang;

        if ctx_state.is_aggregated_view {
            render_replay_notice(
                ui,
                lang,
                tr(
                    lang,
                    "多局聚合视图不提供逐帧回放",
                    "Frame-level replay is unavailable in aggregated view",
                ),
                tr(
                    lang,
                    "回放依赖单局 500Hz 帧窗，请把时间范围切回「当前对局」后查看。",
                    "Replay needs a single run's 500 Hz frame window. Switch the range back to Current Run.",
                ),
                palette::AMBER,
            );
            return;
        }

        let Some(seq) = ctx_state.replay else {
            let detail = ctx_state.replay_error.unwrap_or(tr(
                lang,
                "本局没有 .replay.json 侧车（2026-11-28 之前的旧会话不包含回放数据）。",
                "No .replay.json sidecar for this run (sessions before 2026-11-28 carry no replay data).",
            ));
            render_replay_notice(
                ui,
                lang,
                tr(lang, "本局暂无回放数据", "No replay data for this run"),
                detail,
                palette::TEXT_MUTED,
            );
            return;
        };

        if !seq.is_playable() {
            render_replay_notice(
                ui,
                lang,
                tr(lang, "回放数据不完整", "Replay data is incomplete"),
                tr(
                    lang,
                    "该侧车帧数不足 2 帧或时长异常，无法绘制视口。",
                    "The sidecar has fewer than 2 frames or an invalid duration.",
                ),
                palette::AMBER,
            );
            return;
        }

        let compare_seq = ctx_state.compare_replay.filter(|s| s.is_playable());
        let dual_active = self.compare_sync_enabled && compare_seq.is_some();
        let effective_dur_ms = if let Some(cmp) = compare_seq.filter(|_| self.compare_sync_enabled)
        {
            seq.duration_ms.max(cmp.duration_ms) as f32
        } else {
            seq.duration_ms as f32
        };
        let step_ms = seq.base_interval_ms.max(1) as f32;

        self.sync_session(effective_dur_ms, ctx_state.current_session_path);
        self.handle_keyboard_shortcuts(ui, step_ms, effective_dur_ms);
        self.advance(ui, effective_dur_ms);

        let now_secs = ui.input(|i| i.time);

        // ---- 顶部工具栏 ----
        egui::TopBottomPanel::top("replay_toolbar")
            .exact_height(TOOLBAR_HEIGHT)
            .frame(
                egui::Frame::none()
                    .fill(palette::BG_PANEL)
                    .stroke(Stroke::new(1.0, palette::BORDER))
                    .rounding(Rounding::same(12.0))
                    .inner_margin(Margin::symmetric(10.0, 6.0)),
            )
            .show_inside(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);

                    if pill(ui, self.mode == ReplayViewMode::Fpv, tr(lang, "3D 第一人称", "3D FPV"))
                        .clicked()
                    {
                        self.mode = ReplayViewMode::Fpv;
                    }
                    if pill(
                        ui,
                        self.mode == ReplayViewMode::TargetPlane,
                        tr(lang, "2D 靶面微距", "2D Target Plane"),
                    )
                    .clicked()
                    {
                        self.mode = ReplayViewMode::TargetPlane;
                    }

                    if compare_seq.is_some() {
                        let sync_lbl = if self.compare_sync_enabled {
                            tr(lang, "双局同播:开", "Dual Sync:ON")
                        } else {
                            tr(lang, "双局同播:关", "Dual Sync:OFF")
                        };
                        if pill(ui, self.compare_sync_enabled, sync_lbl)
                            .on_hover_text(tr(
                                lang,
                                "并排同步播放当前对局与对比基准的回放画面",
                                "Play current run and baseline side by side in lockstep",
                            ))
                            .clicked()
                        {
                            self.compare_sync_enabled = !self.compare_sync_enabled;
                        }
                    } else if ctx_state.compare_report.is_some() {
                        ui.label(
                            RichText::new(tr(lang, "对比局无回放", "No Target Replay"))
                                .size(10.5)
                                .color(palette::TEXT_MUTED),
                        )
                        .on_hover_text(tr(
                            lang,
                            "当前所选对比基准缺少 .replay.json 侧车文件",
                            "Selected comparison run has no .replay.json sidecar",
                        ));
                    }

                    ui.add_space(3.0);
                    let play_text = if self.playing {
                        tr(lang, "⏸ 暂停", "⏸ Pause")
                    } else {
                        tr(lang, "▶ 播放", "▶ Play")
                    };
                    if pill(ui, self.playing, play_text).clicked() {
                        self.toggle_play(effective_dur_ms);
                    }

                    for (i, s) in SPEED_STEPS.iter().enumerate() {
                        let text = if (*s - s.round()).abs() < 0.05 {
                            format!("{s:.1}×")
                        } else {
                            format!("{s:.2}×")
                        };
                        if pill(ui, self.speed_idx == i, &text).clicked() {
                            self.speed_idx = i;
                        }
                    }

                    ui.add_space(3.0);
                    // 尾迹窗口：单按钮循环 180 → 320 → 550 ms
                    let trail_label = format!(
                        "{} {}ms",
                        tr(lang, "尾迹", "Trail"),
                        self.trail_ms() as i32
                    );
                    if pill(ui, false, &trail_label).clicked() {
                        self.trail_idx = (self.trail_idx + 1) % TRAIL_STEPS.len();
                    }

                    // Aimlabs 轨迹渐变模式切换（速度五段渐变 vs 时间彩虹渐变）
                    let grad_label = match self.trail_mode {
                        TrailGradientMode::VelocityGradient => {
                            tr(lang, "轨迹:速度渐变", "Trail:Velocity")
                        }
                        TrailGradientMode::TimeRainbow => {
                            tr(lang, "轨迹:时间渐变", "Trail:Time")
                        }
                    };
                    if pill(ui, true, grad_label)
                        .on_hover_text(tr(
                            lang,
                            "点击切换 Aimlabs 3D 准心轨迹渐变模式（速度五段平滑渐变 / 时间彩虹渐变）",
                            "Toggle Aimlabs 3D trail gradient mode (5-stop velocity gradient / time rainbow gradient)",
                        ))
                        .clicked()
                    {
                        self.trail_mode = match self.trail_mode {
                            TrailGradientMode::VelocityGradient => TrailGradientMode::TimeRainbow,
                            TrailGradientMode::TimeRainbow => TrailGradientMode::VelocityGradient,
                        };
                    }

                    // 准心 → 下一击杀目标引导线开关
                    let guide_label = if self.show_next_kill_line {
                        tr(lang, "🎯 目标连线:开", "🎯 Target Line:ON")
                    } else {
                        tr(lang, "🎯 目标连线:关", "🎯 Target Line:OFF")
                    };
                    if pill(ui, self.show_next_kill_line, guide_label)
                        .on_hover_text(tr(
                            lang,
                            "开启或关闭连接准心与下一个被击杀目标的引导线",
                            "Toggle the guide line connecting the crosshair to the next killed target",
                        ))
                        .clicked()
                    {
                        self.show_next_kill_line = !self.show_next_kill_line;
                    }

                    if self.mode == ReplayViewMode::Fpv {
                        // 3D 场景房间背景开关
                        let room_label = if self.show_room_scene {
                            tr(lang, "🏠 3D场景:开", "🏠 3D Scene:ON")
                        } else {
                            tr(lang, "🏠 3D场景:关", "🏠 3D Scene:OFF")
                        };
                        if pill(ui, self.show_room_scene, room_label)
                            .on_hover_text(tr(
                                lang,
                                "显示与 KovaaK's 场景一致的 3D 靶室墙壁、地板与 100cm 瓷砖网格",
                                "Render KovaaK's 3D arena walls, floor, and 100cm tile grid",
                            ))
                            .clicked()
                        {
                            self.show_room_scene = !self.show_room_scene;
                        }

                        // 背景配色来源切换：默认跟随 KovaaK's 配色 vs 单独自定义颜色
                        let bg_src_label = match self.bg_source {
                            BgColorSource::KovaaksSync => {
                                tr(lang, "🎨 配色:跟随KovaaK's", "🎨 Color:KovaaK's")
                            }
                            BgColorSource::CustomColor => {
                                tr(lang, "🎨 配色:自定义", "🎨 Color:Custom")
                            }
                        };
                        if pill(
                            ui,
                            self.bg_source == BgColorSource::CustomColor,
                            bg_src_label,
                        )
                        .on_hover_text(format!(
                            "{} ({})",
                            tr(
                                lang,
                                "默认同步用户 KovaaK's 场景颜色，点击可切换为单独自定义墙/地/天空颜色",
                                "Defaults to your KovaaK's palette; click to set custom wall/floor/sky colors"
                            ),
                            self.kovaaks_palette.source_label
                        ))
                        .clicked()
                        {
                            self.bg_source = match self.bg_source {
                                BgColorSource::KovaaksSync => BgColorSource::CustomColor,
                                BgColorSource::CustomColor => BgColorSource::KovaaksSync,
                            };
                        }

                        if self.bg_source == BgColorSource::CustomColor {
                            ui.label(
                                RichText::new(tr(lang, "墙", "Wall"))
                                    .size(10.0)
                                    .color(palette::TEXT_MUTED),
                            );
                            ui.color_edit_button_srgb(&mut self.custom_wall_rgb);
                            ui.label(
                                RichText::new(tr(lang, "地", "Floor"))
                                    .size(10.0)
                                    .color(palette::TEXT_MUTED),
                            );
                            ui.color_edit_button_srgb(&mut self.custom_floor_rgb);
                            ui.label(
                                RichText::new(tr(lang, "天", "Sky"))
                                    .size(10.0)
                                    .color(palette::TEXT_MUTED),
                            );
                            ui.color_edit_button_srgb(&mut self.custom_sky_rgb);
                            if pill(ui, false, tr(lang, "重置", "Reset"))
                                .on_hover_text(tr(
                                    lang,
                                    "恢复为 KovaaK's 场景配色",
                                    "Reset to KovaaK's palette",
                                ))
                                .clicked()
                            {
                                self.custom_wall_rgb = self.kovaaks_palette.wall_rgb;
                                self.custom_floor_rgb = self.kovaaks_palette.floor_rgb;
                                self.custom_sky_rgb = self.kovaaks_palette.sky_rgb;
                            }
                        }

                        // FOV：单按钮循环 90 → 103 → 120°
                        if pill(ui, false, &format!("FOV {:.0}°", self.hfov())).clicked() {
                            self.fov_idx = (self.fov_idx + 1) % FOV_STEPS.len();
                        }
                    }
                });
            });

        // ---- 底部 CS2 Demo 风格事件时间轴（固定 88px）----
        egui::TopBottomPanel::bottom("replay_timeline")
            .exact_height(TIMELINE_HEIGHT)
            .frame(
                egui::Frame::none()
                    .fill(palette::BG_PANEL)
                    .stroke(Stroke::new(1.0, palette::BORDER))
                    .rounding(Rounding::same(12.0))
                    .inner_margin(Margin::symmetric(10.0, 6.0)),
            )
            .show_inside(ui, |ui| {
                let (scrub_resp, painter) = ui.allocate_painter(
                    Vec2::new(ui.available_width(), TIMELINE_SCRUB_AREA_H),
                    Sense::click_and_drag(),
                );
                let mut hovered_event: Option<usize> = None;
                let mut hovered_time_ms: Option<f32> = None;
                self.paint_cs2_timeline(
                    &painter,
                    scrub_resp.rect,
                    seq,
                    effective_dur_ms,
                    lang,
                    &mut hovered_event,
                    &mut hovered_time_ms,
                );

                // 拖动 / 点击定位
                if scrub_resp.dragged() || scrub_resp.clicked() {
                    if let Some(pos) = scrub_resp.interact_pointer_pos() {
                        let track = timeline_track_rect(scrub_resp.rect);
                        let frac =
                            ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
                        self.playhead_ms = frac * effective_dur_ms;
                        self.playing = false;
                    }
                }

                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 2.0);

                    // CS2 Demo 风格数字时钟与 Tick 计数器
                    let cur_time_str = format_cs2_time_ms(self.playhead_ms);
                    let tot_time_str = format_cs2_time_ms(effective_dur_ms);
                    let cur_tick = seq.tick_at_ms(self.playhead_ms);
                    let tot_tick = seq.total_ticks();

                    egui::Frame::none()
                        .fill(Color32::from_rgb(12, 15, 20))
                        .stroke(Stroke::new(1.0, palette::BORDER_STRONG))
                        .rounding(Rounding::same(6.0))
                        .inner_margin(Margin::symmetric(8.0, 2.0))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!("{cur_time_str} / {tot_time_str}"))
                                    .monospace()
                                    .size(11.5)
                                    .bold()
                                    .color(palette::accent()),
                            );
                            ui.label(
                                RichText::new(format!("Tick {cur_tick}/{tot_tick}"))
                                    .monospace()
                                    .size(10.0)
                                    .color(palette::TEXT_SECONDARY),
                            );
                        });

                    ui.add_space(4.0);
                    let miss_prev = tr(lang, "◀ 上一空枪", "◀ Prev Miss");
                    let miss_next = tr(lang, "下一空枪 ▶", "Next Miss ▶");
                    let kill_prev = tr(lang, "◀ 上次击杀", "◀ Prev Kill");
                    let kill_next = tr(lang, "下次击杀 ▶", "Next Kill ▶");

                    if pill(ui, false, miss_prev).clicked() {
                        self.jump_to_event(seq, KIND_MISS, false, MISS_LEAD_MS, true);
                    }
                    if pill(ui, false, miss_next).clicked() {
                        self.jump_to_event(seq, KIND_MISS, true, MISS_LEAD_MS, true);
                    }
                    if pill(ui, false, kill_prev).clicked() {
                        self.jump_to_event(seq, KIND_KILL, false, MISS_LEAD_MS, false);
                    }
                    if pill(ui, false, kill_next).clicked() {
                        self.jump_to_event(seq, KIND_KILL, true, MISS_LEAD_MS, false);
                    }

                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "{} {} · {} {} · {} {}",
                            tr(lang, "命中", "Hit"),
                            seq.events.iter().filter(|e| e.event_kind == KIND_HIT).count(),
                            tr(lang, "空枪", "Miss"),
                            seq.events
                                .iter()
                                .filter(|e| e.event_kind == KIND_MISS)
                                .count(),
                            tr(lang, "击杀", "Kill"),
                            seq.events
                                .iter()
                                .filter(|e| e.event_kind == KIND_KILL)
                                .count()
                                .max(report.overall_summary.kills_total as usize),
                        ))
                        .size(10.0)
                        .color(palette::TEXT_MUTED),
                    );

                    if let Some(idx) = hovered_event {
                        if let Some(e) = seq.events.get(idx) {
                            ui.label(
                                RichText::new(format!(
                                    "● {} @ {} (Tick #{})",
                                    event_kind_label(e.event_kind, lang),
                                    format_cs2_time_ms(e.t_offset_ms as f32),
                                    seq.tick_at_ms(e.t_offset_ms as f32)
                                ))
                                .size(10.0)
                                .bold()
                                .color(event_kind_color(e.event_kind)),
                            );
                        }
                    } else if let Some(ht) = hovered_time_ms {
                        ui.label(
                            RichText::new(format!(
                                "{} {} · Tick #{}",
                                tr(lang, "预览时刻", "Preview"),
                                format_cs2_time_ms(ht),
                                seq.tick_at_ms(ht)
                            ))
                            .size(10.0)
                            .color(palette::TEXT_SECONDARY),
                        );
                    } else {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "Space 播放/暂停 · ←/→ 逐Tick步进 (Shift×10)",
                                "Space Play/Pause · ←/→ Step Tick (Shift×10)",
                            ))
                            .size(10.0)
                            .color(palette::TEXT_MUTED),
                        );
                    }
                });
            });

        // ---- 中央画布（3D / 2D 双模）----
        let vis_cfg = self.visual_config();
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(Color32::from_rgb(
                vis_cfg.sky_rgb[0],
                vis_cfg.sky_rgb[1],
                vis_cfg.sky_rgb[2],
            )))
            .show_inside(ui, |ui| {
                let size = Vec2::new(
                    ui.available_width().max(64.0),
                    ui.available_height().max(64.0),
                );
                let (resp, painter) = ui.allocate_painter(size, Sense::click_and_drag());
                let canvas = resp.rect;

                if dual_active {
                    if let Some(cmp_seq) = compare_seq {
                        let divider_w = 6.0_f32;
                        let half_w = ((canvas.width() - divider_w) * 0.5).max(32.0);
                        let left_outer = Rect::from_min_max(
                            canvas.left_top(),
                            Pos2::new(canvas.left() + half_w, canvas.bottom()),
                        );
                        let right_outer = Rect::from_min_max(
                            Pos2::new(canvas.left() + half_w + divider_w, canvas.top()),
                            canvas.right_bottom(),
                        );
                        let divider_rect = Rect::from_min_max(
                            Pos2::new(left_outer.right(), canvas.top()),
                            Pos2::new(right_outer.left(), canvas.bottom()),
                        );
                        painter.rect_filled(divider_rect, 0.0, palette::BG_ROOT);
                        painter.line_segment(
                            [
                                Pos2::new(divider_rect.center().x, divider_rect.top()),
                                Pos2::new(divider_rect.center().x, divider_rect.bottom()),
                            ],
                            Stroke::new(1.0, palette::BORDER_STRONG),
                        );

                        let hdr_h = 26.0_f32.min(canvas.height() * 0.25);
                        let left_hdr = Rect::from_min_max(
                            left_outer.left_top(),
                            Pos2::new(left_outer.right(), left_outer.top() + hdr_h),
                        );
                        let left_view = Rect::from_min_max(
                            Pos2::new(left_outer.left(), left_hdr.bottom()),
                            left_outer.right_bottom(),
                        );
                        let right_hdr = Rect::from_min_max(
                            right_outer.left_top(),
                            Pos2::new(right_outer.right(), right_outer.top() + hdr_h),
                        );
                        let right_view = Rect::from_min_max(
                            Pos2::new(right_outer.left(), right_hdr.bottom()),
                            right_outer.right_bottom(),
                        );

                        paint_replay_pane_header(
                            &painter.with_clip_rect(left_hdr),
                            left_hdr,
                            palette::accent(),
                            tr(lang, "当前对局", "Current Run"),
                            Some(report),
                            seq,
                            self.playhead_ms,
                            lang,
                        );
                        paint_replay_pane_header(
                            &painter.with_clip_rect(right_hdr),
                            right_hdr,
                            palette::GOLD,
                            tr(lang, "对比基准", "Baseline"),
                            ctx_state.compare_report,
                            cmp_seq,
                            self.playhead_ms,
                            lang,
                        );

                        let left_t = self.playhead_ms.min(seq.duration_ms as f32);
                        if let Some(frame) = seq.sample_at(left_t) {
                            let left_clip = painter.with_clip_rect(left_view);
                            match self.mode {
                                ReplayViewMode::Fpv => paint_fpv(
                                    &left_clip,
                                    left_view,
                                    seq,
                                    &frame,
                                    self.trail_ms(),
                                    self.hfov(),
                                    vis_cfg,
                                    now_secs,
                                    lang,
                                ),
                                ReplayViewMode::TargetPlane => paint_target_plane(
                                    &left_clip,
                                    left_view,
                                    seq,
                                    &frame,
                                    self.trail_ms(),
                                    vis_cfg,
                                    lang,
                                ),
                            }
                        }

                        let right_t = self.playhead_ms.min(cmp_seq.duration_ms as f32);
                        if let Some(frame) = cmp_seq.sample_at(right_t) {
                            let right_clip = painter.with_clip_rect(right_view);
                            match self.mode {
                                ReplayViewMode::Fpv => paint_fpv(
                                    &right_clip,
                                    right_view,
                                    cmp_seq,
                                    &frame,
                                    self.trail_ms(),
                                    self.hfov(),
                                    vis_cfg,
                                    now_secs,
                                    lang,
                                ),
                                ReplayViewMode::TargetPlane => paint_target_plane(
                                    &right_clip,
                                    right_view,
                                    cmp_seq,
                                    &frame,
                                    self.trail_ms(),
                                    vis_cfg,
                                    lang,
                                ),
                            }
                        }
                    }
                } else {
                    let clip = painter.with_clip_rect(canvas);
                    if let Some(frame) = seq.sample_at(self.playhead_ms) {
                        match self.mode {
                            ReplayViewMode::Fpv => paint_fpv(
                                &clip,
                                canvas,
                                seq,
                                &frame,
                                self.trail_ms(),
                                self.hfov(),
                                vis_cfg,
                                now_secs,
                                lang,
                            ),
                            ReplayViewMode::TargetPlane => paint_target_plane(
                                &clip,
                                canvas,
                                seq,
                                &frame,
                                self.trail_ms(),
                                vis_cfg,
                                lang,
                            ),
                        }
                    }
                }

                // 单击画布切换播放（不干扰拖拽）
                if resp.clicked() {
                    self.toggle_play(effective_dur_ms);
                }
            });
    }
}

// ============================================================================
// 双局并排分屏页眉栏 & 3D 第一人称视口
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn paint_replay_pane_header(
    painter: &egui::Painter,
    rect: Rect,
    accent: Color32,
    role_tag: &str,
    report: Option<&AiCoachSessionReport>,
    seq: &ReplaySequence,
    playhead_ms: f32,
    lang: UiLang,
) {
    painter.rect_filled(rect, 0.0, palette::BG_PANEL);
    painter.line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, palette::BORDER),
    );
    painter.rect_filled(
        Rect::from_min_max(rect.left_top(), Pos2::new(rect.left() + 3.0, rect.bottom())),
        0.0,
        accent,
    );

    let left_text = if let Some(rep) = report {
        let ts = format_timestamp_short(&rep.session_meta.timestamp_utc);
        let ts_part = if ts.is_empty() {
            String::new()
        } else {
            format!(" · {ts}")
        };
        format!(
            "{role_tag}  ·  Score {:.1} · Acc {:.1}%{ts_part}",
            rep.session_meta.integrity_check.official_score,
            rep.overall_summary.accuracy_pct
        )
    } else {
        role_tag.to_string()
    };

    painter.text(
        Pos2::new(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        left_text,
        FontId::proportional(11.0),
        accent,
    );

    let seq_dur = seq.duration_ms as f32;
    let clamped_t = playhead_ms.clamp(0.0, seq_dur);
    let ended = playhead_ms > seq_dur + 1.0;
    let right_text = if ended {
        format!(
            "{} / {}  ({})",
            format_cs2_time_ms(clamped_t),
            format_cs2_time_ms(seq_dur),
            tr(lang, "已结束", "Ended")
        )
    } else {
        format!(
            "{} / {}",
            format_cs2_time_ms(clamped_t),
            format_cs2_time_ms(seq_dur)
        )
    };
    painter.text(
        Pos2::new(rect.right() - 10.0, rect.center().y),
        Align2::RIGHT_CENTER,
        right_text,
        FontId::monospace(10.5),
        if ended {
            palette::AMBER
        } else {
            palette::TEXT_SECONDARY
        },
    );
}

// ============================================================================
// 3D 第一人称视口（含 KovaaK's 场景靶室、Aimlabs 渐变轨迹与下一击杀目标连线）
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn paint_fpv(
    painter: &egui::Painter,
    rect: Rect,
    seq: &ReplaySequence,
    frame: &InterpolatedFrame,
    trail_ms: f32,
    hfov: f32,
    vis_cfg: FpvVisualConfig,
    now_secs: f64,
    lang: UiLang,
) {
    // 1. 填充天空/深景底色
    let sky_col = Color32::from_rgb(vis_cfg.sky_rgb[0], vis_cfg.sky_rgb[1], vis_cfg.sky_rgb[2]);
    painter.rect_filled(rect, 0.0, sky_col);

    // 2. 绘制 KovaaK's 3D 靶室背景（地面、天花板、四壁与 100cm 标准瓷砖网格）
    if vis_cfg.show_room_scene {
        if let Some(bounds) = seq.room_bounds {
            paint_kovaaks_3d_room(painter, rect, frame, hfov, &bounds, vis_cfg);
        }
    } else {
        // 极简天球经纬线模式
        paint_celestial_grid(painter, rect, frame, hfov);
    }

    // 3. 距离主目标的空间深度（用于把角度事件与准心轨迹锚定在目标同一深度平面）
    let guide_target = seq.resolve_guide_target(frame);
    let anchor_dist = guide_target
        .map(|(_, pos, _)| dist3(pos, frame.cam_pos))
        .or_else(|| {
            frame
                .target_pos(frame.primary_uid)
                .map(|p| dist3(p, frame.cam_pos))
        })
        .filter(|d| *d > 50.0)
        .unwrap_or(500.0)
        .clamp(120.0, 4000.0);

    // 4. 目标体绘制（先画目标体，再画引导线与准心轨迹，避免靶体遮盖准心与轨迹）
    for &(uid, pos) in &frame.targets {
        let Some(meta) = seq.target_meta(uid) else {
            continue;
        };
        let is_primary = uid == frame.primary_uid;
        let is_next_kill = guide_target
            .map(|(g_uid, _, is_k)| g_uid == uid && is_k)
            .unwrap_or(false);
        paint_target_body(
            painter,
            rect,
            meta,
            pos,
            frame,
            hfov,
            is_primary,
            is_next_kill,
            vis_cfg.target_override_rgb,
            now_secs,
        );
    }

    // 5. 「准心 → 下一个被击杀目标」引导连线（用户可自主开启/关闭）
    if vis_cfg.show_next_kill_line {
        if let Some((target_uid, target_pos, is_next_kill)) = guide_target {
            paint_next_kill_guide_line_3d(
                painter,
                rect,
                seq,
                frame,
                target_uid,
                target_pos,
                is_next_kill,
                hfov,
                lang,
            );
        }
    }

    // 6. Aimlabs 风格连续 RGB 渐变准心轨迹
    paint_trail_3d(
        painter,
        rect,
        seq,
        frame,
        trail_ms,
        hfov,
        anchor_dist,
        vis_cfg.trail_mode,
    );

    // 7. 射击 / 击杀事件标记（限制在尾迹窗口内）
    let t_now = frame.t_ms;
    for e in &seq.events {
        let t = e.t_offset_ms as f32;
        if t > t_now || t < t_now - trail_ms.max(180.0) {
            continue;
        }
        let dir = direction_from_pitch_yaw(
            e.pitch_centi_deg as f32 / 100.0,
            e.yaw_centi_deg as f32 / 100.0,
        );
        let world = [
            frame.cam_pos[0] + dir[0] * anchor_dist,
            frame.cam_pos[1] + dir[1] * anchor_dist,
            frame.cam_pos[2] + dir[2] * anchor_dist,
        ];
        let Some((p, _, _)) = project_world_to_screen(
            world,
            frame.cam_pos,
            frame.pitch_deg,
            frame.yaw_deg,
            hfov,
            rect,
        ) else {
            continue;
        };
        let age = (t_now - t) / trail_ms.max(1.0);
        let alpha = (1.0 - age * 0.65).clamp(0.2, 1.0);
        paint_event_marker(painter, p, e.event_kind, alpha, 1.0, lang);
    }

    // 8. 准星
    paint_crosshair(painter, rect.center(), 6.0, 2.0);

    // 9. HUD 读数与 Aimlabs 渐变色标图例
    paint_fpv_hud_and_legend(painter, rect, seq, frame, trail_ms, hfov, vis_cfg, lang);
}

/// 渲染与 KovaaK's 靶场一致的 3D 房间（地板、天花板、四壁面片及 100–200cm 瓷砖网格线）。
fn paint_kovaaks_3d_room(
    painter: &egui::Painter,
    rect: Rect,
    frame: &InterpolatedFrame,
    hfov: f32,
    b: &RoomBoundsCm,
    vis: FpvVisualConfig,
) {
    let wall_base = Color32::from_rgb(vis.wall_rgb[0], vis.wall_rgb[1], vis.wall_rgb[2]);
    let floor_base = Color32::from_rgb(vis.floor_rgb[0], vis.floor_rgb[1], vis.floor_rgb[2]);
    let ceil_base = lerp_color_rgb(
        Color32::from_rgb(vis.sky_rgb[0], vis.sky_rgb[1], vis.sky_rgb[2]),
        wall_base,
        0.35,
    );

    // 轻微明暗区分前后与左右墙，增强 3D 空间立体感（模仿 KovaaK's 顶光漫反射）
    let wall_front_back = wall_base;
    let wall_left_right = scale_rgb_brightness(wall_base, 0.86);

    let faces: [([[f32; 3]; 4], Color32); 6] = [
        // 地板 (z = min_z)
        (
            [
                [b.min_x, b.min_y, b.min_z],
                [b.max_x, b.min_y, b.min_z],
                [b.max_x, b.max_y, b.min_z],
                [b.min_x, b.max_y, b.min_z],
            ],
            floor_base,
        ),
        // 天花板 (z = max_z)
        (
            [
                [b.min_x, b.min_y, b.max_z],
                [b.max_x, b.min_y, b.max_z],
                [b.max_x, b.max_y, b.max_z],
                [b.min_x, b.max_y, b.max_z],
            ],
            ceil_base,
        ),
        // 前主靶墙 (x = max_x)
        (
            [
                [b.max_x, b.min_y, b.min_z],
                [b.max_x, b.max_y, b.min_z],
                [b.max_x, b.max_y, b.max_z],
                [b.max_x, b.min_y, b.max_z],
            ],
            wall_front_back,
        ),
        // 后墙 (x = min_x)
        (
            [
                [b.min_x, b.min_y, b.min_z],
                [b.min_x, b.max_y, b.min_z],
                [b.min_x, b.max_y, b.max_z],
                [b.min_x, b.min_y, b.max_z],
            ],
            wall_front_back,
        ),
        // 左墙 (y = min_y)
        (
            [
                [b.min_x, b.min_y, b.min_z],
                [b.max_x, b.min_y, b.min_z],
                [b.max_x, b.min_y, b.max_z],
                [b.min_x, b.min_y, b.max_z],
            ],
            wall_left_right,
        ),
        // 右墙 (y = max_y)
        (
            [
                [b.min_x, b.max_y, b.min_z],
                [b.max_x, b.max_y, b.min_z],
                [b.max_x, b.max_y, b.max_z],
                [b.min_x, b.max_y, b.max_z],
            ],
            wall_left_right,
        ),
    ];

    for (quad, color) in faces {
        let poly = project_world_polygon_clipped(
            &quad,
            frame.cam_pos,
            frame.pitch_deg,
            frame.yaw_deg,
            hfov,
            rect,
        );
        if poly.len() >= 3 {
            painter.add(egui::Shape::convex_polygon(poly, color, Stroke::NONE));
        }
    }

    // 绘制 KovaaK's 标志性的墙壁与地板瓷砖网格线
    let draw_seg = |a: [f32; 3], b_pt: [f32; 3], stroke: Stroke| {
        if let Some([pa, pb]) = project_world_segment_clipped(
            a,
            b_pt,
            frame.cam_pos,
            frame.pitch_deg,
            frame.yaw_deg,
            hfov,
            rect,
        ) {
            painter.line_segment([pa, pb], stroke);
        }
    };

    let wall_grid_col = Color32::from_rgba_unmultiplied(
        vis.wall_rgb[0].saturating_add(28),
        vis.wall_rgb[1].saturating_add(32),
        vis.wall_rgb[2].saturating_add(40),
        115,
    );
    let floor_grid_col = Color32::from_rgba_unmultiplied(
        vis.floor_rgb[0].saturating_add(26),
        vis.floor_rgb[1].saturating_add(30),
        vis.floor_rgb[2].saturating_add(38),
        125,
    );
    let corner_seam_stroke = Stroke::new(
        1.5,
        Color32::from_rgba_unmultiplied(
            vis.wall_rgb[0].saturating_div(2),
            vis.wall_rgb[1].saturating_div(2),
            vis.wall_rgb[2].saturating_div(2),
            210,
        ),
    );
    let wall_grid_stroke = Stroke::new(0.9, wall_grid_col);
    let floor_grid_stroke = Stroke::new(0.9, floor_grid_col);

    let step = b.tile_step_cm.max(100.0);

    // 地板 (z = min_z) 网格线
    let mut x = b.min_x;
    while x <= b.max_x + 0.5 {
        draw_seg([x, b.min_y, b.min_z], [x, b.max_y, b.min_z], floor_grid_stroke);
        // 左右墙竖向砖缝 (y = min_y / max_y)
        draw_seg([x, b.min_y, b.min_z], [x, b.min_y, b.max_z], wall_grid_stroke);
        draw_seg([x, b.max_y, b.min_z], [x, b.max_y, b.max_z], wall_grid_stroke);
        x += step;
    }

    let mut y = b.min_y;
    while y <= b.max_y + 0.5 {
        draw_seg([b.min_x, y, b.min_z], [b.max_x, y, b.min_z], floor_grid_stroke);
        // 前后靶墙竖向砖缝 (x = min_x / max_x)
        draw_seg([b.max_x, y, b.min_z], [b.max_x, y, b.max_z], wall_grid_stroke);
        draw_seg([b.min_x, y, b.min_z], [b.min_x, y, b.max_z], wall_grid_stroke);
        y += step;
    }

    // 四面墙的水平砖缝 (z 方向分层)
    let mut z = b.min_z + step;
    while z < b.max_z - 0.5 {
        draw_seg([b.max_x, b.min_y, z], [b.max_x, b.max_y, z], wall_grid_stroke);
        draw_seg([b.min_x, b.min_y, z], [b.min_x, b.max_y, z], wall_grid_stroke);
        draw_seg([b.min_x, b.min_y, z], [b.max_x, b.min_y, z], wall_grid_stroke);
        draw_seg([b.min_x, b.max_y, z], [b.max_x, b.max_y, z], wall_grid_stroke);
        z += step;
    }

    // 房间 12 条结构折角线（强化墙地交界透视感）
    for &z_edge in &[b.min_z, b.max_z] {
        draw_seg([b.min_x, b.min_y, z_edge], [b.max_x, b.min_y, z_edge], corner_seam_stroke);
        draw_seg([b.max_x, b.min_y, z_edge], [b.max_x, b.max_y, z_edge], corner_seam_stroke);
        draw_seg([b.max_x, b.max_y, z_edge], [b.min_x, b.max_y, z_edge], corner_seam_stroke);
        draw_seg([b.min_x, b.max_y, z_edge], [b.min_x, b.min_y, z_edge], corner_seam_stroke);
    }
    for &(cx, cy) in &[
        (b.min_x, b.min_y),
        (b.max_x, b.min_y),
        (b.max_x, b.max_y),
        (b.min_x, b.max_y),
    ] {
        draw_seg([cx, cy, b.min_z], [cx, cy, b.max_z], corner_seam_stroke);
    }
}

/// 极简天球经纬线（当用户关闭 3D 场景房间时作为方向参照）
fn paint_celestial_grid(
    painter: &egui::Painter,
    rect: Rect,
    frame: &InterpolatedFrame,
    hfov: f32,
) {
    let project_dir = |pitch: f32, yaw: f32| -> Option<Pos2> {
        project_direction_to_screen(
            direction_from_pitch_yaw(pitch, yaw),
            frame.pitch_deg,
            frame.yaw_deg,
            hfov,
            rect,
        )
        .map(|(p, _)| p)
    };

    for pitch in (-60..=60).step_by(15) {
        let stroke = if pitch == 0 {
            Stroke::new(1.3, Color32::from_rgba_unmultiplied(40, 78, 78, 150))
        } else {
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(30, 58, 78, 96))
        };
        let mut prev: Option<Pos2> = None;
        for yaw in (-180..=180).step_by(10) {
            let p = project_dir(pitch as f32, yaw as f32);
            if let (Some(a), Some(b)) = (prev, p) {
                painter.line_segment([a, b], stroke);
            }
            prev = p;
        }
    }

    for yaw in (-180..=180).step_by(15) {
        let stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(30, 58, 78, 92));
        let mut prev: Option<Pos2> = None;
        for pitch in (-70..=70).step_by(5) {
            let p = project_dir(pitch as f32, yaw as f32);
            if let (Some(a), Some(b)) = (prev, p) {
                painter.line_segment([a, b], stroke);
            }
            prev = p;
        }
    }
}

/// 3D 视口中绘制「准心 → 下一个被击杀目标」的引导线、方向箭头与角度偏差读数。
#[allow(clippy::too_many_arguments)]
fn paint_next_kill_guide_line_3d(
    painter: &egui::Painter,
    rect: Rect,
    seq: &ReplaySequence,
    frame: &InterpolatedFrame,
    target_uid: u16,
    target_pos: [f32; 3],
    is_next_kill: bool,
    hfov: f32,
    lang: UiLang,
) {
    let crosshair = rect.center();
    let ang_deg = sightline_angle_to_target_deg(
        frame.cam_pos,
        frame.pitch_deg,
        frame.yaw_deg,
        target_pos,
    );
    let line_col = if is_next_kill {
        GUIDE_KILL_LOCK_COLOR
    } else {
        GUIDE_LINE_COLOR
    };

    if let Some((target_screen, depth, focal)) = project_world_to_screen(
        target_pos,
        frame.cam_pos,
        frame.pitch_deg,
        frame.yaw_deg,
        hfov,
        rect,
    ) {
        let delta = target_screen - crosshair;
        let dist_px = delta.length();
        if dist_px > 6.0 {
            draw_dashed_line(
                painter,
                crosshair,
                target_screen,
                Stroke::new(1.6, line_col.linear_multiply(0.88)),
                7.0,
                4.5,
            );
            // 目标中心锁定小菱形
            painter.circle_filled(target_screen, 3.0, line_col);
        }

        // 若为即将击杀的目标，在目标外围绘制 Aimlabs 风格的金色准星锁定四角括号
        if is_next_kill {
            let r_cm = seq
                .target_meta(target_uid)
                .map(|m| m.radius_cm.max(m.half_height_cm))
                .unwrap_or(45.0);
            let r_px = ((r_cm / depth) * focal).clamp(8.0, 120.0) + 5.0;
            paint_target_lock_brackets(painter, target_screen, r_px, line_col);
        }

        // 在引导线中点偏上标注剩余角度距离 Δθ
        if dist_px > 42.0 {
            let mid = Pos2::new(
                crosshair.x + delta.x * 0.52,
                crosshair.y + delta.y * 0.52 - 9.0,
            );
            let tag = if is_next_kill {
                format!("{} {:.1}°", tr(lang, "下一击杀", "Next Kill"), ang_deg)
            } else {
                format!("Δ {:.1}°", ang_deg)
            };
            painter.text(
                mid,
                Align2::CENTER_BOTTOM,
                tag,
                FontId::proportional(9.5),
                line_col,
            );
        }
    } else {
        // 目标在视野背面或 >90° 侧方：利用近平面裁剪从准心前方锚点向目标真实 3D 坐标投射方向指示线
        let aim_dir = direction_from_pitch_yaw(frame.pitch_deg, frame.yaw_deg);
        let front_anchor = [
            frame.cam_pos[0] + aim_dir[0] * 200.0,
            frame.cam_pos[1] + aim_dir[1] * 200.0,
            frame.cam_pos[2] + aim_dir[2] * 200.0,
        ];
        if let Some([_, edge_pt]) = project_world_segment_clipped(
            front_anchor,
            target_pos,
            frame.cam_pos,
            frame.pitch_deg,
            frame.yaw_deg,
            hfov,
            rect,
        ) {
            draw_dashed_line(
                painter,
                crosshair,
                edge_pt,
                Stroke::new(1.5, line_col.linear_multiply(0.75)),
                6.0,
                5.0,
            );
        }
    }
}

/// 在目标四周绘制四角锁定框（标识「下一击杀目标」）
fn paint_target_lock_brackets(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32) {
    let arm = (radius * 0.38).clamp(4.0, 14.0);
    let stroke = Stroke::new(1.5, color);
    for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let corner = Pos2::new(center.x + sx * radius, center.y + sy * radius);
        painter.line_segment(
            [corner, Pos2::new(corner.x - sx * arm, corner.y)],
            stroke,
        );
        painter.line_segment(
            [corner, Pos2::new(corner.x, corner.y - sy * arm)],
            stroke,
        );
    }
}

/// 3D 尾迹：在尾迹窗口内按 4 ms 高密重采样，渲染 Aimlabs 风格连续 RGB 渐变轨迹。
#[allow(clippy::too_many_arguments)]
fn paint_trail_3d(
    painter: &egui::Painter,
    rect: Rect,
    seq: &ReplaySequence,
    frame: &InterpolatedFrame,
    trail_ms: f32,
    hfov: f32,
    anchor_dist: f32,
    trail_mode: TrailGradientMode,
) {
    let start = (frame.t_ms - trail_ms).max(0.0);
    let step = 4.0_f32; // 250Hz 加密插值步长，使高速甩枪弧线与颜色过渡丝滑连续
    let mut prev: Option<(Pos2, InterpolatedFrame)> = None;
    let mut t = start;
    while t <= frame.t_ms + 0.01 {
        let Some(sample) = seq.sample_at(t) else {
            break;
        };
        let dir = direction_from_pitch_yaw(sample.pitch_deg, sample.yaw_deg);
        let world = [
            sample.cam_pos[0] + dir[0] * anchor_dist,
            sample.cam_pos[1] + dir[1] * anchor_dist,
            sample.cam_pos[2] + dir[2] * anchor_dist,
        ];
        let screen = project_world_to_screen(
            world,
            frame.cam_pos,
            frame.pitch_deg,
            frame.yaw_deg,
            hfov,
            rect,
        )
        .map(|(p, _, _)| p);

        if let (Some((a, prev_sample)), Some(b)) = (prev, screen) {
            let speed = angular_speed_deg_s(&prev_sample, &sample);
            let recency = ((t - start) / trail_ms.max(1.0)).clamp(0.0, 1.0);
            let width = 1.1 + 2.8 * recency * recency;
            let base_col = match trail_mode {
                TrailGradientMode::VelocityGradient => aimlabs_speed_gradient_color(speed),
                TrailGradientMode::TimeRainbow => aimlabs_time_gradient_color(recency),
            };
            let alpha_fade = 0.18 + 0.82 * recency.powf(0.85);
            // 外层微光晕 + 内层高亮芯线，复刻 Aimlabs 3D 轨迹质感
            painter.line_segment(
                [a, b],
                Stroke::new(width + 1.6, base_col.linear_multiply(alpha_fade * 0.25)),
            );
            painter.line_segment([a, b], Stroke::new(width, base_col.linear_multiply(alpha_fade)));
        }
        prev = screen.map(|p| (p, sample));
        t += step;
    }
}

/// 绘制单个目标体（球 / 胶囊 / 盒），盒体棱线支持近平面裁剪，杜绝近距闪烁消失。
#[allow(clippy::too_many_arguments)]
fn paint_target_body(
    painter: &egui::Painter,
    rect: Rect,
    meta: &ReplayTargetMeta,
    pos: [f32; 3],
    frame: &InterpolatedFrame,
    hfov: f32,
    is_primary: bool,
    is_next_kill: bool,
    target_override_rgb: Option<[u8; 3]>,
    now_secs: f64,
) {
    let project = |p: [f32; 3]| {
        project_world_to_screen(p, frame.cam_pos, frame.pitch_deg, frame.yaw_deg, hfov, rect)
    };
    let (half_w, half_h) = collider_half_extent_cm(meta);

    let (fill_col, stroke_col) = if let Some([r, g, b]) = target_override_rgb {
        (
            Color32::from_rgba_unmultiplied(r, g, b, 175),
            Color32::from_rgb(r.saturating_add(45), g.saturating_add(45), b.saturating_add(45)),
        )
    } else {
        (TARGET_FILL, TARGET_STROKE)
    };

    match meta.collider_kind {
        replay_collider_kind::CAPSULE => {
            let cap_off = (half_h - half_w).max(0.0);
            let top = [pos[0], pos[1], pos[2] + cap_off];
            let bottom = [pos[0], pos[1], pos[2] - cap_off];
            let (Some((p_top, d_top, focal)), Some((p_bot, d_bot, _))) =
                (project(top), project(bottom))
            else {
                return;
            };
            let r_top = (half_w / d_top) * focal;
            let r_bot = (half_w / d_bot) * focal;
            if r_top < 0.5 || r_bot < 0.5 {
                return;
            }
            let body = Rect::from_min_max(
                Pos2::new(p_top.x - r_top.min(r_bot), p_top.y),
                Pos2::new(p_top.x + r_top.min(r_bot), p_bot.y),
            );
            if body.height() > 1.0 {
                let rounding =
                    Rounding::same(r_top.min(r_bot).min(body.height() * 0.5).max(1.0));
                painter.rect_filled(body, rounding, fill_col);
                painter.circle_filled(p_top, r_top, fill_col);
                painter.circle_filled(p_bot, r_bot, fill_col);
                painter.circle_stroke(p_top, r_top, Stroke::new(1.2, stroke_col));
                painter.circle_stroke(p_bot, r_bot, Stroke::new(1.2, stroke_col));
            }
            if is_primary || is_next_kill {
                let pulse = 3.0 + 2.0 * ((now_secs as f32) * 3.0).sin();
                if let Some(p) = project(pos) {
                    let ring_col = if is_next_kill {
                        GUIDE_KILL_LOCK_COLOR
                    } else {
                        palette::ORANGE
                    };
                    painter.circle_stroke(
                        p.0,
                        (half_w.max(half_h) / p.1) * p.2 + pulse,
                        Stroke::new(1.2, ring_col),
                    );
                }
            }
        }
        replay_collider_kind::BOX => {
            // P1 修复：盒体 8 个世界顶点使用近平面裁剪线段 + 有效前方顶点凸包，不在单角点过近时整块丢弃
            let mut world_corners = [[0.0_f32; 3]; 8];
            let mut visible_pts: Vec<Pos2> = Vec::with_capacity(8);
            for (i, sx) in [-half_w, half_w].iter().enumerate() {
                for (j, sy) in [-half_w, half_w].iter().enumerate() {
                    for (k, sz) in [-half_h, half_h].iter().enumerate() {
                        let idx = i | (j << 1) | (k << 2);
                        let wp = [pos[0] + sx, pos[1] + sy, pos[2] + sz];
                        world_corners[idx] = wp;
                        if let Some((p, _, _)) = project(wp) {
                            visible_pts.push(p);
                        }
                    }
                }
            }
            if visible_pts.is_empty() {
                return;
            }
            if visible_pts.len() >= 3 {
                let hull = convex_hull(visible_pts.clone());
                if hull.len() >= 3 {
                    painter.add(egui::Shape::convex_polygon(
                        hull,
                        fill_col,
                        Stroke::new(1.0, stroke_col.linear_multiply(0.7)),
                    ));
                }
            }
            for (a, b) in [
                (0, 1),
                (0, 2),
                (0, 4),
                (1, 3),
                (1, 5),
                (2, 3),
                (2, 6),
                (3, 7),
                (4, 5),
                (4, 6),
                (5, 7),
                (6, 7),
            ] {
                if let Some([pa, pb]) = project_world_segment_clipped(
                    world_corners[a],
                    world_corners[b],
                    frame.cam_pos,
                    frame.pitch_deg,
                    frame.yaw_deg,
                    hfov,
                    rect,
                ) {
                    painter.line_segment(
                        [pa, pb],
                        Stroke::new(1.0, stroke_col.linear_multiply(0.85)),
                    );
                }
            }
            if is_primary || is_next_kill {
                let n = visible_pts.len() as f32;
                let center = Pos2::new(
                    visible_pts.iter().map(|p| p.x).sum::<f32>() / n,
                    visible_pts.iter().map(|p| p.y).sum::<f32>() / n,
                );
                let pulse = 3.0 + 2.0 * ((now_secs as f32) * 3.0).sin();
                let radius = visible_pts
                    .iter()
                    .map(|p| (*p - center).length())
                    .fold(0.0_f32, f32::max);
                let ring_col = if is_next_kill {
                    GUIDE_KILL_LOCK_COLOR
                } else {
                    palette::ORANGE
                };
                painter.circle_stroke(center, radius + pulse, Stroke::new(1.2, ring_col));
            }
        }
        _ => {
            let Some((c, depth, focal)) = project(pos) else {
                return;
            };
            let r_px = (half_w / depth) * focal;
            if r_px < 0.6 {
                return;
            }
            painter.circle_filled(c, r_px, fill_col);
            painter.circle_stroke(c, r_px, Stroke::new(1.2, stroke_col));
            painter.circle_filled(
                Pos2::new(c.x - r_px * 0.34, c.y - r_px * 0.36),
                (r_px * 0.34).max(0.8),
                Color32::from_rgba_unmultiplied(255, 255, 255, 28),
            );
            if is_primary || is_next_kill {
                let pulse = 3.0 + 2.0 * ((now_secs as f32) * 3.0).sin();
                let ring_col = if is_next_kill {
                    GUIDE_KILL_LOCK_COLOR
                } else {
                    palette::ORANGE
                };
                painter.circle_stroke(c, r_px + pulse, Stroke::new(1.2, ring_col));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_fpv_hud_and_legend(
    painter: &egui::Painter,
    rect: Rect,
    seq: &ReplaySequence,
    frame: &InterpolatedFrame,
    trail_ms: f32,
    hfov: f32,
    vis_cfg: FpvVisualConfig,
    lang: UiLang,
) {
    if let Some(meta) = seq.target_meta(frame.primary_uid) {
        if let Some(pos) = frame.target_pos(frame.primary_uid) {
            let dist = dist3(pos, frame.cam_pos) / 100.0;
            let (hw, hh) = collider_half_extent_cm(meta);
            let kind_label = collider_label(meta.collider_kind, lang);
            painter.text(
                Pos2::new(rect.left() + 12.0, rect.top() + 10.0),
                Align2::LEFT_TOP,
                format!(
                    "{}  {:.2} m   R {:.0}cm / H {:.0}cm",
                    kind_label,
                    dist,
                    hw * 2.0,
                    hh * 2.0
                ),
                FontId::proportional(11.0),
                palette::TEXT_SECONDARY,
            );
        }
    }

    painter.text(
        Pos2::new(rect.left() + 12.0, rect.top() + 28.0),
        Align2::LEFT_TOP,
        format!(
            "{}  {} {:.0}°  trail {}ms",
            tr(lang, "第一人称", "FPV"),
            tr(lang, "水平 FOV", "HFOV"),
            hfov,
            trail_ms as i32
        ),
        FontId::proportional(10.0),
        palette::TEXT_MUTED,
    );

    if seq.is_truncated_window {
        painter.text(
            Pos2::new(rect.left() + 12.0, rect.top() + 46.0),
            Align2::LEFT_TOP,
            tr(
                lang,
                "⚠ 超长局：仅展示最近 160s 帧窗",
                "⚠ Long run: showing the latest 160s window only",
            ),
            FontId::proportional(10.0),
            Color32::from_rgb(245, 158, 11),
        );
    }

    let mut scen: String = seq.scenario_name.chars().take(42).collect();
    if seq.scenario_name.chars().count() > 42 {
        scen.push('…');
    }
    painter.text(
        Pos2::new(rect.right() - 12.0, rect.top() + 10.0),
        Align2::RIGHT_TOP,
        scen,
        FontId::proportional(11.0),
        palette::TEXT_SECONDARY,
    );
    painter.text(
        Pos2::new(rect.right() - 12.0, rect.top() + 28.0),
        Align2::RIGHT_TOP,
        format!(
            "{:.0} Hz · {} {}",
            seq.sample_rate_hz(),
            seq.cam_keys.len(),
            tr(lang, "相机关键帧", "cam keys")
        ),
        FontId::proportional(10.0),
        palette::TEXT_MUTED,
    );

    // 左下角连续渐变图例条（Aimlabs 风格）
    let legend_y = rect.bottom() - 16.0;
    let mut x = rect.left() + 12.0;
    let bar_w = 88.0;
    let bar_h = 6.0;
    let bar_rect = Rect::from_min_size(Pos2::new(x, legend_y - 3.0), Vec2::new(bar_w, bar_h));
    let segs = 22usize;
    for i in 0..segs {
        let t0 = i as f32 / segs as f32;
        let t1 = (i + 1) as f32 / segs as f32;
        let col = match vis_cfg.trail_mode {
            TrailGradientMode::VelocityGradient => aimlabs_speed_gradient_color(t0 * 460.0),
            TrailGradientMode::TimeRainbow => aimlabs_time_gradient_color(t0),
        };
        let r_seg = Rect::from_min_max(
            Pos2::new(bar_rect.left() + bar_w * t0, bar_rect.top()),
            Pos2::new(bar_rect.left() + bar_w * t1, bar_rect.bottom()),
        );
        painter.rect_filled(r_seg, 0.0, col);
    }
    x += bar_w + 8.0;
    let legend_text = match vis_cfg.trail_mode {
        TrailGradientMode::VelocityGradient => tr(
            lang,
            "慢速跟枪 → 微调 → 高速甩枪 → 极限爆发 (连续速度渐变)",
            "Slow Track → Micro → Fast Flick → Peak Burst (Velocity Gradient)",
        ),
        TrailGradientMode::TimeRainbow => tr(
            lang,
            "历史尾迹 → 当前准星 (Aimlabs 时间彩虹渐变)",
            "Older Trail → Current Crosshair (Aimlabs Time Gradient)",
        ),
    };
    painter.text(
        Pos2::new(x, legend_y),
        Align2::LEFT_CENTER,
        legend_text,
        FontId::proportional(9.5),
        palette::TEXT_SECONDARY,
    );
}

// ============================================================================
// 2D 靶面微距（同样接入 Aimlabs 连续渐变与目标引导连线）
// ============================================================================

fn paint_target_plane(
    painter: &egui::Painter,
    rect: Rect,
    seq: &ReplaySequence,
    frame: &InterpolatedFrame,
    trail_ms: f32,
    vis_cfg: FpvVisualConfig,
    lang: UiLang,
) {
    painter.rect_filled(rect, 0.0, Color32::from_rgb(13, 15, 19));
    let center = rect.center();

    let guide_target = seq.resolve_guide_target(frame);
    let active_uid = guide_target
        .map(|(u, _, _)| u)
        .filter(|&u| u != 0)
        .unwrap_or(frame.primary_uid);

    let Some(meta) = seq.target_meta(active_uid) else {
        painter.text(
            center,
            Align2::CENTER_CENTER,
            tr(lang, "当前帧没有主目标", "No primary target at this frame"),
            FontId::proportional(13.0),
            palette::TEXT_MUTED,
        );
        return;
    };

    let (half_w, half_h) = collider_half_extent_cm(meta);
    let scale = (rect.height() * 0.84) / (6.0 * half_w.max(1.0));
    let r_px = half_w * scale;
    let h_px = half_h * scale;

    for k in 1..=3 {
        draw_dashed_circle(
            painter,
            center,
            r_px * k as f32,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(45, 212, 191, 40)),
            28,
        );
    }
    draw_dashed_line(
        painter,
        Pos2::new(rect.left(), center.y),
        Pos2::new(rect.right(), center.y),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(56, 189, 248, 34)),
        6.0,
        6.0,
    );
    draw_dashed_line(
        painter,
        Pos2::new(center.x, rect.top()),
        Pos2::new(center.x, rect.bottom()),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(56, 189, 248, 34)),
        6.0,
        6.0,
    );

    match meta.collider_kind {
        replay_collider_kind::CAPSULE => {
            let body = Rect::from_center_size(center, Vec2::new(2.0 * r_px, 2.0 * h_px));
            painter.rect_filled(body, Rounding::same(r_px), TARGET_FILL);
            painter.rect_stroke(body, Rounding::same(r_px), Stroke::new(1.6, TARGET_STROKE));
        }
        replay_collider_kind::BOX => {
            let body = Rect::from_center_size(center, Vec2::new(2.0 * r_px, 2.0 * h_px));
            painter.rect_filled(body, Rounding::same(2.0), TARGET_FILL);
            painter.rect_stroke(body, Rounding::same(2.0), Stroke::new(1.6, TARGET_STROKE));
        }
        _ => {
            painter.circle_filled(center, r_px, TARGET_FILL);
            painter.circle_stroke(center, r_px, Stroke::new(1.6, TARGET_STROKE));
        }
    }

    // (du, dv) Aimlabs 连续渐变轨迹
    let start = (frame.t_ms - trail_ms).max(0.0);
    let mut prev: Option<(Pos2, InterpolatedFrame)> = None;
    let mut t = start;
    while t <= frame.t_ms + 0.01 {
        let Some(sample) = seq.sample_at(t) else {
            break;
        };
        let Some(target_pos) = sample.target_pos(active_uid) else {
            prev = None;
            t += 4.0;
            continue;
        };
        let off = project_ray_to_target_plane(
            sample.cam_pos,
            target_pos,
            sample.pitch_deg,
            sample.yaw_deg,
        );
        let screen = off.map(|o| Pos2::new(center.x + o.x * scale, center.y - o.y * scale));
        if let (Some((a, prev_sample)), Some(b)) = (prev, screen) {
            let speed = angular_speed_deg_s(&prev_sample, &sample);
            let recency = ((t - start) / trail_ms.max(1.0)).clamp(0.0, 1.0);
            let base_col = match vis_cfg.trail_mode {
                TrailGradientMode::VelocityGradient => aimlabs_speed_gradient_color(speed),
                TrailGradientMode::TimeRainbow => aimlabs_time_gradient_color(recency),
            };
            painter.line_segment(
                [a, b],
                Stroke::new(
                    1.1 + 2.6 * recency * recency,
                    base_col.linear_multiply(0.20 + 0.80 * recency),
                ),
            );
        }
        prev = screen.map(|p| (p, sample));
        t += 4.0;
    }

    // 当前准星位置 & 准心到靶心引导线
    if let Some(target_pos) = frame.target_pos(active_uid) {
        if let Some(off) = project_ray_to_target_plane(
            frame.cam_pos,
            target_pos,
            frame.pitch_deg,
            frame.yaw_deg,
        ) {
            let p = Pos2::new(center.x + off.x * scale, center.y - off.y * scale);
            if vis_cfg.show_next_kill_line && (p - center).length() > 4.0 {
                draw_dashed_line(
                    painter,
                    p,
                    center,
                    Stroke::new(1.5, GUIDE_KILL_LOCK_COLOR.linear_multiply(0.85)),
                    6.0,
                    4.0,
                );
            }
            paint_crosshair(painter, p, 5.0, 2.0);
            let dist = dist3(target_pos, frame.cam_pos) / 100.0;
            painter.text(
                Pos2::new(rect.left() + 12.0, rect.top() + 10.0),
                Align2::LEFT_TOP,
                format!(
                    "{}  {:.2} m   du {:+.1} cm  dv {:+.1} cm",
                    collider_label(meta.collider_kind, lang),
                    dist,
                    off.x,
                    off.y
                ),
                FontId::proportional(11.0),
                palette::TEXT_SECONDARY,
            );
        }
    }

    for e in &seq.events {
        let t = e.t_offset_ms as f32;
        if t > frame.t_ms || t < frame.t_ms - trail_ms.max(150.0) {
            continue;
        }
        let p = Pos2::new(
            center.x + (e.plane_du_mm as f32 / 10.0) * scale,
            center.y - (e.plane_dv_mm as f32 / 10.0) * scale,
        );
        let age = (frame.t_ms - t) / trail_ms.max(1.0);
        paint_event_marker(
            painter,
            p,
            e.event_kind,
            (1.0 - age * 0.65).clamp(0.2, 1.0),
            1.1,
            lang,
        );
    }

    painter.text(
        Pos2::new(rect.right() - 12.0, rect.bottom() - 18.0),
        Align2::RIGHT_BOTTOM,
        tr(lang, "视野 6R（每环 1R）", "FOV 6R (1R per ring)"),
        FontId::proportional(10.0),
        palette::TEXT_MUTED,
    );
}

// ============================================================================
// CS2 Demo 风格时间轴（带时间刻度尺、悬停时刻气泡与事件分层标记）
// ============================================================================

fn timeline_track_rect(outer: Rect) -> Rect {
    Rect::from_min_max(
        Pos2::new(outer.left() + 10.0, outer.top() + 13.0),
        Pos2::new(outer.right() - 10.0, outer.top() + 27.0),
    )
}

impl ReplayTab {
    #[allow(clippy::too_many_arguments)]
    fn paint_cs2_timeline(
        &self,
        painter: &egui::Painter,
        outer: Rect,
        seq: &ReplaySequence,
        dur_ms_override: f32,
        lang: UiLang,
        hovered_event: &mut Option<usize>,
        hovered_time_ms: &mut Option<f32>,
    ) {
        let track = timeline_track_rect(outer);
        let dur_ms = dur_ms_override.max(seq.duration_ms as f32).max(1.0);

        // 1. 轨道槽与已播放进度填充
        painter.rect_filled(track, 4.0, Color32::from_rgb(18, 21, 27));
        painter.rect_stroke(track, 4.0, Stroke::new(1.0, palette::BORDER));

        let frac = (self.playhead_ms / dur_ms).clamp(0.0, 1.0);
        let head_x = track.left() + track.width() * frac;
        let filled = Rect::from_min_max(track.left_top(), Pos2::new(head_x, track.bottom()));
        painter.rect_filled(
            filled,
            3.0,
            Color32::from_rgba_unmultiplied(20, 96, 92, 155),
        );

        // 2. CS2 Demo 风格底部时间刻度尺（自适应主/副秒级刻度与时间戳标签）
        let dur_sec = (dur_ms / 1000.0).ceil() as u32;
        let (major_step_s, minor_step_s) = if dur_sec <= 25 {
            (5u32, 1u32)
        } else if dur_sec <= 75 {
            (10u32, 2u32)
        } else if dur_sec <= 180 {
            (15u32, 5u32)
        } else {
            (30u32, 10u32)
        };

        let mut s = 0u32;
        while s <= dur_sec {
            let t_ms = (s * 1000) as f32;
            if t_ms <= dur_ms + 50.0 {
                let ratio = (t_ms / dur_ms).clamp(0.0, 1.0);
                let x = track.left() + track.width() * ratio;
                let is_major = s % major_step_s == 0;
                if is_major {
                    painter.line_segment(
                        [
                            Pos2::new(x, track.bottom()),
                            Pos2::new(x, track.bottom() + 5.0),
                        ],
                        Stroke::new(1.1, Color32::from_rgba_unmultiplied(148, 163, 184, 150)),
                    );
                    let align = if s == 0 {
                        Align2::LEFT_TOP
                    } else if t_ms >= dur_ms - 500.0 {
                        Align2::RIGHT_TOP
                    } else {
                        Align2::CENTER_TOP
                    };
                    painter.text(
                        Pos2::new(x, track.bottom() + 6.0),
                        align,
                        format_ruler_tick_sec(s),
                        FontId::monospace(9.0),
                        palette::TEXT_MUTED,
                    );
                } else if s % minor_step_s == 0 {
                    painter.line_segment(
                        [
                            Pos2::new(x, track.bottom()),
                            Pos2::new(x, track.bottom() + 3.0),
                        ],
                        Stroke::new(0.8, Color32::from_rgba_unmultiplied(100, 116, 139, 95)),
                    );
                }
            }
            s += minor_step_s.max(1);
        }

        // 3. 战斗事件标记（Kill 贴顶金色菱形旗标、Miss 轨道内下沿品红点、Hit 绿细线）
        let pointer_pos = painter.ctx().pointer_hover_pos();
        let mut best_hover_dist = 5.5_f32;
        for (idx, e) in seq.events.iter().enumerate() {
            let x = track.left() + track.width() * (e.t_offset_ms as f32 / dur_ms);
            match e.event_kind {
                KIND_KILL => {
                    painter.line_segment(
                        [Pos2::new(x, track.top() - 7.0), Pos2::new(x, track.top())],
                        Stroke::new(1.8, EVENT_KILL),
                    );
                    painter.add(egui::Shape::convex_polygon(
                        vec![
                            Pos2::new(x, track.top() - 11.0),
                            Pos2::new(x + 3.2, track.top() - 7.5),
                            Pos2::new(x, track.top() - 4.0),
                            Pos2::new(x - 3.2, track.top() - 7.5),
                        ],
                        EVENT_KILL,
                        Stroke::NONE,
                    ));
                }
                KIND_MISS => {
                    painter.circle_filled(Pos2::new(x, track.bottom() - 2.8), 2.5, EVENT_MISS);
                }
                _ => {
                    painter.line_segment(
                        [
                            Pos2::new(x, track.center().y - 3.2),
                            Pos2::new(x, track.center().y + 3.2),
                        ],
                        Stroke::new(1.0, EVENT_HIT.linear_multiply(0.75)),
                    );
                }
            }
            if let Some(pointer) = pointer_pos {
                if outer.contains(pointer) {
                    let d = (pointer.x - x).abs();
                    if d <= best_hover_dist {
                        best_hover_dist = d;
                        *hovered_event = Some(idx);
                    }
                }
            }
        }

        // 4. CS2 Demo 悬停预览游标与顶部浮动时间戳胶囊
        if let Some(pointer) = pointer_pos {
            if outer.contains(pointer) {
                let h_frac = ((pointer.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
                let h_ms = h_frac * dur_ms;
                let hx = track.left() + track.width() * h_frac;
                *hovered_time_ms = Some(h_ms);

                painter.line_segment(
                    [
                        Pos2::new(hx, track.top() - 4.0),
                        Pos2::new(hx, track.bottom() + 4.0),
                    ],
                    Stroke::new(1.2, Color32::from_rgba_unmultiplied(241, 245, 249, 170)),
                );

                let tip_text = if let Some(ev_idx) = *hovered_event {
                    let ev = &seq.events[ev_idx];
                    format!(
                        "{} · {}",
                        format_cs2_time_ms(ev.t_offset_ms as f32),
                        event_kind_label(ev.event_kind, lang)
                    )
                } else {
                    format!(
                        "{} · T#{}",
                        format_cs2_time_ms(h_ms),
                        seq.tick_at_ms(h_ms)
                    )
                };
                let galley = painter.layout_no_wrap(
                    tip_text,
                    FontId::monospace(9.5),
                    palette::TEXT_PRIMARY,
                );
                let pill_w = galley.size().x + 10.0;
                let pill_h = 14.0;
                let pill_x = hx.clamp(
                    track.left() + pill_w * 0.5,
                    track.right() - pill_w * 0.5,
                );
                let pill_rect = Rect::from_center_size(
                    Pos2::new(pill_x, outer.top() + 5.5),
                    Vec2::new(pill_w, pill_h),
                );
                painter.rect_filled(pill_rect, 4.0, Color32::from_rgba_premultiplied(11, 13, 18, 235));
                painter.rect_stroke(pill_rect, 4.0, Stroke::new(1.0, palette::accent()));
                painter.galley(
                    Pos2::new(pill_rect.left() + 5.0, pill_rect.top() + 1.5),
                    galley,
                    palette::TEXT_PRIMARY,
                );
            }
        }

        // 5. 当前播放头（CS2 风格亮青竖针 + 双层圆环手柄）
        painter.line_segment(
            [
                Pos2::new(head_x, track.top() - 4.0),
                Pos2::new(head_x, track.bottom() + 4.0),
            ],
            Stroke::new(2.2, palette::accent()),
        );
        painter.circle_filled(Pos2::new(head_x, track.center().y), 5.0, palette::accent());
        painter.circle_filled(
            Pos2::new(head_x, track.center().y),
            2.2,
            Color32::from_rgb(6, 8, 10),
        );
    }
}

// ============================================================================
// Aimlabs 连续 RGB 渐变着色器与通用绘图小件
// ============================================================================

#[inline]
fn lerp_color_rgb(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

#[inline]
fn scale_rgb_brightness(c: Color32, factor: f32) -> Color32 {
    let sc = |v: u8| ((v as f32) * factor).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(sc(c.r()), sc(c.g()), sc(c.b()))
}

/// Aimlabs 3D 回放风格：将瞬时角速度（`°/s`）映射为五段平滑连续渐变的 RGB 颜色。
///
/// - `0 .. 35 °/s`：冰蓝 [`AIMLABS_SPEED_SLOW`] → 翠绿 [`AIMLABS_SPEED_TRACK`]
/// - `35 .. 120 °/s`：翠绿 [`AIMLABS_SPEED_TRACK`] → 明黄 [`AIMLABS_SPEED_MICRO`]
/// - `120 .. 260 °/s`：明黄 [`AIMLABS_SPEED_MICRO`] → 琥珀橙 [`AIMLABS_SPEED_FLICK`]
/// - `260 .. 460 °/s`：琥珀橙 [`AIMLABS_SPEED_FLICK`] → 霓虹品红 [`AIMLABS_SPEED_BURST`]
pub fn aimlabs_speed_gradient_color(speed_deg_s: f32) -> Color32 {
    let s = if speed_deg_s.is_finite() {
        speed_deg_s.max(0.0)
    } else {
        0.0
    };
    if s < 35.0 {
        lerp_color_rgb(AIMLABS_SPEED_SLOW, AIMLABS_SPEED_TRACK, s / 35.0)
    } else if s < 120.0 {
        lerp_color_rgb(AIMLABS_SPEED_TRACK, AIMLABS_SPEED_MICRO, (s - 35.0) / 85.0)
    } else if s < 260.0 {
        lerp_color_rgb(AIMLABS_SPEED_MICRO, AIMLABS_SPEED_FLICK, (s - 120.0) / 140.0)
    } else {
        lerp_color_rgb(AIMLABS_SPEED_FLICK, AIMLABS_SPEED_BURST, (s - 260.0) / 200.0)
    }
}

/// Aimlabs 时间彩虹渐变：按轨迹新旧程度 `recency ∈ [0.0, 1.0]` 平滑插值（深紫 → 电光青 → 翠绿 → 暖金）。
pub fn aimlabs_time_gradient_color(recency: f32) -> Color32 {
    let r = recency.clamp(0.0, 1.0);
    let c0 = Color32::from_rgb(139, 92, 246); // 尾端紫罗兰
    let c1 = Color32::from_rgb(56, 189, 248); // 中段电光蓝
    let c2 = Color32::from_rgb(52, 211, 153); // 前段薄荷绿
    let c3 = Color32::from_rgb(250, 204, 21); // 准心端暖金
    if r < 0.33 {
        lerp_color_rgb(c0, c1, r / 0.33)
    } else if r < 0.66 {
        lerp_color_rgb(c1, c2, (r - 0.33) / 0.33)
    } else {
        lerp_color_rgb(c2, c3, (r - 0.66) / 0.34)
    }
}

fn paint_crosshair(painter: &egui::Painter, c: Pos2, arm: f32, gap: f32) {
    let stroke = Stroke::new(1.4, Color32::from_rgba_unmultiplied(226, 232, 240, 210));
    for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
        painter.line_segment(
            [
                Pos2::new(c.x + dx * gap, c.y + dy * gap),
                Pos2::new(c.x + dx * (gap + arm), c.y + dy * (gap + arm)),
            ],
            stroke,
        );
    }
    painter.circle_filled(c, 1.6, Color32::from_rgba_unmultiplied(226, 232, 240, 230));
}

fn paint_event_marker(
    painter: &egui::Painter,
    p: Pos2,
    kind: u8,
    alpha: f32,
    scale: f32,
    lang: UiLang,
) {
    let a = |c: Color32| -> Color32 {
        Color32::from_rgba_unmultiplied(
            (c.r() as f32 * alpha) as u8,
            (c.g() as f32 * alpha) as u8,
            (c.b() as f32 * alpha) as u8,
            (255.0 * alpha) as u8,
        )
    };
    match kind {
        KIND_KILL => {
            let r = 6.0 * scale + 7.0 * (1.0 - alpha).clamp(0.0, 1.0);
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(p.x, p.y - r),
                    Pos2::new(p.x + r, p.y),
                    Pos2::new(p.x, p.y + r),
                    Pos2::new(p.x - r, p.y),
                ],
                Color32::TRANSPARENT,
                Stroke::new(1.6, a(EVENT_KILL)),
            ));
            painter.text(
                Pos2::new(p.x, p.y - r - 2.0),
                Align2::CENTER_BOTTOM,
                tr(lang, "击杀", "Kill"),
                FontId::proportional(9.0),
                a(EVENT_KILL),
            );
        }
        KIND_MISS => {
            let r = 5.0 * scale;
            let stroke = Stroke::new(1.6, a(EVENT_MISS));
            painter.line_segment(
                [Pos2::new(p.x - r, p.y - r), Pos2::new(p.x + r, p.y + r)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(p.x + r, p.y - r), Pos2::new(p.x - r, p.y + r)],
                stroke,
            );
        }
        _ => {
            painter.circle_stroke(p, 5.5 * scale, Stroke::new(1.6, a(EVENT_HIT)));
        }
    }
}

fn event_kind_label(kind: u8, lang: UiLang) -> &'static str {
    match kind {
        KIND_KILL => tr(lang, "击杀", "Kill"),
        KIND_MISS => tr(lang, "空枪", "Miss"),
        _ => tr(lang, "命中", "Hit"),
    }
}

fn event_kind_color(kind: u8) -> Color32 {
    match kind {
        KIND_KILL => EVENT_KILL,
        KIND_MISS => EVENT_MISS,
        _ => EVENT_HIT,
    }
}

fn collider_label(kind: u8, lang: UiLang) -> &'static str {
    match kind {
        replay_collider_kind::CAPSULE => tr(lang, "胶囊", "Capsule"),
        replay_collider_kind::BOX => tr(lang, "盒体", "Box"),
        _ => tr(lang, "球体", "Sphere"),
    }
}

/// 胶囊按钮（静态画法，不依赖全局样式，保证暗底上一致可读）
fn pill(ui: &mut egui::Ui, active: bool, text: &str) -> egui::Response {
    let btn = egui::Button::new(
        RichText::new(text)
            .size(10.5)
            .bold()
            .color(if active {
                palette::TEXT_DARK
            } else {
                palette::TEXT_SECONDARY
            }),
    )
    .fill(if active {
        palette::ORANGE
    } else {
        palette::BG_CARD_ALT
    })
    .stroke(if active {
        Stroke::NONE
    } else {
        Stroke::new(1.0, palette::BORDER)
    })
    .rounding(Rounding::same(9.0))
    .min_size(Vec2::new(0.0, 22.0));
    ui.add(btn)
}

fn render_replay_notice(
    ui: &mut egui::Ui,
    _lang: UiLang,
    title: &str,
    detail: &str,
    accent: Color32,
) {
    ui.add_space(12.0);
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, accent.linear_multiply(0.35)))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(16.0, 14.0))
        .show(ui, |ui| {
            ui.label(RichText::new(title).size(14.0).bold().color(accent));
            ui.add_space(6.0);
            ui.label(
                RichText::new(detail)
                    .size(11.5)
                    .color(palette::TEXT_SECONDARY),
            );
        });
}

#[inline]
fn dist3(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// Andrew monotone chain 凸包（盒体可见角点的半透明填充用）。
fn convex_hull(mut points: Vec<Pos2>) -> Vec<Pos2> {
    if points.len() < 3 {
        return points;
    }
    points.sort_by(|a, b| {
        a.x.partial_cmp(&b.x)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.y.partial_cmp(&b.y).unwrap_or(std::cmp::Ordering::Equal))
    });
    let cross = |o: Pos2, a: Pos2, b: Pos2| -> f32 {
        (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x)
    };
    let mut lower: Vec<Pos2> = Vec::new();
    for p in &points {
        while lower.len() >= 2
            && cross(lower[lower.len() - 2], lower[lower.len() - 1], *p) <= 0.0
        {
            lower.pop();
        }
        lower.push(*p);
    }
    let mut upper: Vec<Pos2> = Vec::new();
    for p in points.iter().rev() {
        while upper.len() >= 2
            && cross(upper[upper.len() - 2], upper[upper.len() - 1], *p) <= 0.0
        {
            upper.pop();
        }
        upper.push(*p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    if lower.len() < 3 {
        return Vec::new();
    }
    lower
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::replay_math::ReplaySequence;
    use crate::types::{ReplayCombatEvent, ReplayFrameTuple, SessionReplayData};

    fn sample_replay(frames: Vec<ReplayFrameTuple>) -> SessionReplayData {
        SessionReplayData {
            replay_version: crate::types::REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "UnitTest".to_string(),
            session_start_utc_ms: 0,
            duration_ms: 16,
            base_interval_ms: 8,
            cam_origin_cm: [0, 0, 0],
            cam_keys: vec![(0, [0, 0, 0])],
            target_catalog: vec![ReplayTargetMeta {
                target_uid: 1,
                collider_kind: replay_collider_kind::SPHERE,
                radius_cm: 50.0,
                half_height_cm: 50.0,
                anchor_pos_cm: [1000, 0, 0],
            }],
            frames,
            events: vec![ReplayCombatEvent {
                t_offset_ms: 8,
                event_kind: KIND_MISS,
                target_uid: 1,
                plane_du_mm: 8,
                plane_dv_mm: -4,
                pitch_centi_deg: 0,
                yaw_centi_deg: 0,
            }],
            is_truncated_window: false,
            map_boxes: vec![],
        }
    }

    fn triple_frames() -> Vec<ReplayFrameTuple> {
        vec![
            ReplayFrameTuple(0, 0, 100, 1, vec![1], vec![]),
            ReplayFrameTuple(8, 0, 300, 1, vec![], vec![]),
            ReplayFrameTuple(8, 0, 500, 1, vec![], vec![]),
        ]
    }

    #[test]
    fn test_format_cs2_time_ms() {
        assert_eq!(format_cs2_time_ms(0.0), "00:00.00");
        assert_eq!(format_cs2_time_ms(12_345.0), "00:12.34");
        assert_eq!(format_cs2_time_ms(65_890.0), "01:05.89");
    }

    #[test]
    fn test_aimlabs_continuous_gradient_varies_smoothly() {
        let c_slow = aimlabs_speed_gradient_color(0.0);
        let c_mid = aimlabs_speed_gradient_color(80.0);
        let c_fast = aimlabs_speed_gradient_color(500.0);
        assert_eq!(c_slow, AIMLABS_SPEED_SLOW);
        assert_eq!(c_fast, AIMLABS_SPEED_BURST);
        assert_ne!(c_mid, c_slow);
        assert_ne!(c_mid, c_fast);
    }

    #[test]
    fn test_replay_tab_jump_to_miss_rewinds_and_slows() {
        let replay = sample_replay(triple_frames());
        let seq = ReplaySequence::build(&replay);
        let mut tab = ReplayTab::new();
        tab.playhead_ms = 0.0;
        tab.speed_idx = 2;
        tab.jump_to_event(&seq, KIND_MISS, true, MISS_LEAD_MS, true);
        assert_eq!(tab.playhead_ms, 0.0);
        assert_eq!(tab.speed(), 0.25);
        assert!(tab.playing);
    }

    #[test]
    fn test_replay_tab_next_miss_wraps_none_at_end() {
        let seq = ReplaySequence::build(&sample_replay(triple_frames()));
        let mut tab = ReplayTab::new();
        tab.playhead_ms = 12.0;
        tab.jump_to_event(&seq, KIND_MISS, true, MISS_LEAD_MS, true);
        assert_eq!(tab.playhead_ms, 12.0);
    }

    #[test]
    fn test_convex_hull_of_square_with_inner_points() {
        let pts = vec![
            Pos2::new(0.0, 0.0),
            Pos2::new(10.0, 0.0),
            Pos2::new(10.0, 10.0),
            Pos2::new(0.0, 10.0),
            Pos2::new(5.0, 5.0),
        ];
        let hull = convex_hull(pts);
        assert_eq!(hull.len(), 4);
    }

    #[test]
    fn test_view_mode_switch_keeps_playhead() {
        let seq = ReplaySequence::build(&sample_replay(triple_frames()));
        let path = std::path::Path::new("unit_replay.json");
        let mut tab = ReplayTab::new();
        tab.sync_session(seq.duration_ms as f32, Some(path));
        assert_eq!(tab.playhead_ms, 0.0);

        tab.playhead_ms = 4.0;
        tab.mode = ReplayViewMode::TargetPlane;
        tab.sync_session(seq.duration_ms as f32, Some(path));
        assert_eq!(tab.playhead_ms, 4.0);

        tab.sync_session(
            seq.duration_ms as f32,
            Some(std::path::Path::new("other.json")),
        );
        assert_eq!(tab.playhead_ms, 0.0);
    }

    #[test]
    fn test_replay_panel_headless_render_both_modes() {
        use crate::gui::data::SessionSummaryEntry;

        let frames = vec![
            ReplayFrameTuple(0, 0, 0, 1, vec![1], vec![]),
            ReplayFrameTuple(8, 300, 0, 1, vec![], vec![(1, 20, 0, 0)]),
            ReplayFrameTuple(8, 0, 0, 1, vec![], vec![]),
        ];
        let replay = sample_replay(frames);
        let seq = ReplaySequence::build(&replay);
        let report = AiCoachSessionReport::default();

        let ctx = egui::Context::default();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..Default::default()
        };

        let mut tab = ReplayTab::new();
        let mut shot = None;
        let mut req_tab = None;
        let mut req_session = None;
        let sessions: Vec<SessionSummaryEntry> = Vec::new();

        for mode in [ReplayViewMode::Fpv, ReplayViewMode::TargetPlane] {
            tab.mode = mode;
            tab.playhead_ms = 6.0;
            let mut ctx_state = TabSharedContext {
                selected_shot_id: &mut shot,
                requested_tab: &mut req_tab,
                requested_session_path: &mut req_session,
                current_session_path: None,
                all_sessions: &sessions,
                lang: UiLang::Zh,
                is_aggregated_view: false,
                aggregated_run_count: 1,
                replay: Some(&seq),
                replay_error: None,
                compare_report: None,
                compare_replay: None,
            };
            let out = ctx.run(raw_input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tab.ui(ui, &report, &mut ctx_state);
                });
            });
            assert!(
                !out.shapes.is_empty(),
                "{mode:?} 模式无绘制图元，回放面板可能未渲染"
            );
        }
    }

    #[test]
    fn test_replay_panel_dual_compare_sync_render() {
        use crate::gui::data::SessionSummaryEntry;

        let frames_cur = vec![
            ReplayFrameTuple(0, 0, 0, 1, vec![1], vec![]),
            ReplayFrameTuple(8, 200, 0, 1, vec![], vec![(1, 10, 0, 0)]),
            ReplayFrameTuple(8, 0, 0, 1, vec![], vec![]),
        ];
        let frames_cmp = vec![
            ReplayFrameTuple(0, 0, 0, 1, vec![1], vec![]),
            ReplayFrameTuple(8, 100, 0, 1, vec![], vec![]),
            ReplayFrameTuple(8, 200, 0, 1, vec![], vec![]),
            ReplayFrameTuple(8, 300, 0, 1, vec![], vec![]),
            ReplayFrameTuple(8, 400, 0, 1, vec![], vec![]),
        ];
        let seq_cur = ReplaySequence::build(&sample_replay(frames_cur));
        let mut cmp_raw = sample_replay(frames_cmp);
        cmp_raw.duration_ms = 32;
        let seq_cmp = ReplaySequence::build(&cmp_raw);
        let report_cur = AiCoachSessionReport::default();
        let report_cmp = AiCoachSessionReport::default();

        let ctx = egui::Context::default();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..Default::default()
        };

        let mut tab = ReplayTab::new();
        tab.compare_sync_enabled = true;
        let mut shot = None;
        let mut req_tab = None;
        let mut req_session = None;
        let sessions: Vec<SessionSummaryEntry> = Vec::new();
        let cur_path = std::path::Path::new("dual_cur.json");

        for mode in [ReplayViewMode::Fpv, ReplayViewMode::TargetPlane] {
            tab.mode = mode;
            tab.sync_session(seq_cur.duration_ms.max(seq_cmp.duration_ms) as f32, Some(cur_path));
            // 超过当前局 (16ms) 但仍在对比局 (32ms) 内：不得被截断到 16ms
            tab.playhead_ms = 24.0;
            let mut ctx_state = TabSharedContext {
                selected_shot_id: &mut shot,
                requested_tab: &mut req_tab,
                requested_session_path: &mut req_session,
                current_session_path: Some(cur_path),
                all_sessions: &sessions,
                lang: UiLang::Zh,
                is_aggregated_view: false,
                aggregated_run_count: 1,
                replay: Some(&seq_cur),
                replay_error: None,
                compare_report: Some(&report_cmp),
                compare_replay: Some(&seq_cmp),
            };
            let out = ctx.run(raw_input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tab.ui(ui, &report_cur, &mut ctx_state);
                });
            });
            assert!(
                !out.shapes.is_empty(),
                "双局同步回放 {mode:?} 模式无绘制图元"
            );
            assert!(
                (tab.playhead_ms - 24.0).abs() < 1e-3,
                "双局同播播放头应保留在较长局范围内 (24.0ms)，实际 {}",
                tab.playhead_ms
            );
        }
    }
}
