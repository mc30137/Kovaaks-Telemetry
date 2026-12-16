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

use crate::collector::sce_map_loader::ScenarioMapStatus;
use crate::collector::sensitivity::{detect_kovaaks_palette, DetectedKovaaksPalette};
use crate::gui::app::{TabSharedContext, TelemetryTab};
use crate::gui::data::format_timestamp_short;
use crate::gui::i18n::{tr, UiLang};
use crate::gui::replay_math::{
    angular_speed_deg_s, collider_half_extent_cm, direction_from_pitch_yaw,
    project_direction_to_screen, project_ray_to_target_plane, project_world_polygon_clipped,
    project_world_segment_clipped, project_world_to_screen, sightline_angle_to_target_deg,
    trace_fit_scale, wrap_angle_180, InterpolatedFrame, KillTraceClassification,
    KillTraceSegment2D, ReplaySequence, RoomBoundsCm, TraceBounds2D,
};
use crate::gui::replay_spatial_overlay::{
    paint_spatial_heatmap_3d, FpvViewCamera, SpatialOverlayMode,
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

/// 目标主体默认填充（暖红）与自定义目标默认色
const TARGET_FILL: Color32 = Color32::from_rgba_premultiplied(80, 29, 30, 168);
const TARGET_STROKE: Color32 = Color32::from_rgb(248, 113, 113);
const DEFAULT_TARGET_RGB: [u8; 3] = [248, 113, 113];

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
    /// RefleK's 风格 2D 轨迹回放（右下角附带可拖动靶面微距悬浮窗）
    Trace2D,
}

/// 2D 轨迹时间范围模式（对齐 RefleK's `TrailMode`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trace2DTrailScope {
    /// 从起点到当前播放头的完整轨迹
    Full,
    /// 最近 2 秒渐隐尾迹
    Last2s,
    /// 短时间窗（复用工具栏 `TRAIL_STEPS`）
    ShortWindow,
}

/// 2D 轨迹事件标记显示模式（对齐 RefleK's `ClickMode`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trace2DClickMode {
    /// 显示全部射击/命中/空枪/击杀标记
    All,
    /// 仅显示击杀与空枪标记
    KillsAndMisses,
    /// 隐藏事件标记
    None,
}

/// 2D 轨迹着色模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trace2DColorMode {
    /// RefleK's 经典蓝→红连续渐变
    RefleksBlueRed,
    /// Aimlabs 角速度热力五段渐变
    VelocityHeat,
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
    spatial_overlay_mode: SpatialOverlayMode,
    fpv_look_yaw_off: f32,
    fpv_look_pitch_off: f32,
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
    /// 用户单独设置的自定义目标靶体颜色
    pub(crate) custom_target_rgb: [u8; 3],
    /// 3D 视口全对局射击热点叠加模式（会话内瞬态状态，不写盘）
    pub(crate) spatial_overlay_mode: SpatialOverlayMode,
    /// 暂停态 3D 自由环顾临时偏航角偏移（度）
    fpv_look_yaw_off: f32,
    /// 暂停态 3D 自由环顾临时俯仰角偏移（度）
    fpv_look_pitch_off: f32,
    /// 上一次渲染的对比局身份（用于检测对比基准切换并复位自由环顾）
    last_compare_key: Option<u64>,
    /// 是否开启「当前对局 vs 对比基准」双局并排同步回放
    pub(crate) compare_sync_enabled: bool,
    /// 2D 轨迹：路径显示范围（完整 / 最近 2s / 短尾迹）
    trace2d_trail_scope: Trace2DTrailScope,
    /// 2D 轨迹：视角是否自动跟随当前准星位置
    trace2d_auto_follow: bool,
    /// 2D 轨迹：事件标记显示模式
    trace2d_click_mode: Trace2DClickMode,
    /// 2D 轨迹：是否显示 3D 靶标在 2D 角度平面的半透明投影圈
    trace2d_show_targets: bool,
    /// 2D 轨迹：着色模式（RefleK's 蓝红渐变 vs 速度热力）
    trace2d_color_mode: Trace2DColorMode,
    /// 2D 轨迹：缩放倍率（默认 1.0）
    trace2d_zoom: f32,
    /// 2D 轨迹：静态视角下的中心角度坐标（`None` 时自动居中到包围盒中心）
    trace2d_center: Option<[f32; 2]>,
    /// 2D 轨迹：当前选中的击杀编号（`kill_idx`，用于高亮段与区间循环播放）
    trace2d_selected_kill: Option<usize>,
    /// 右下角「靶面微距」悬浮小窗是否展开显示
    pip_visible: bool,
    /// 右下角「靶面微距」悬浮小窗是否放大尺寸（`216px <-> 300px`）
    pip_expanded: bool,
    /// 右下角「靶面微距」悬浮小窗相对默认右下角停靠位的拖拽偏移
    pip_offset_from_br: Vec2,
    /// 外层滚动视口可用高度提示（由宿主页面在进入 ScrollArea 前注入，用于自适应画布高度）
    viewport_height_hint: Option<f32>,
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
            custom_target_rgb: kv_pal.target_rgb.unwrap_or(DEFAULT_TARGET_RGB),
            spatial_overlay_mode: SpatialOverlayMode::Off,
            fpv_look_yaw_off: 0.0,
            fpv_look_pitch_off: 0.0,
            last_compare_key: None,
            kovaaks_palette: kv_pal,
            compare_sync_enabled: false,
            trace2d_trail_scope: Trace2DTrailScope::Last2s,
            trace2d_auto_follow: false,
            trace2d_click_mode: Trace2DClickMode::All,
            trace2d_show_targets: true,
            trace2d_color_mode: Trace2DColorMode::RefleksBlueRed,
            trace2d_zoom: 1.0,
            trace2d_center: None,
            trace2d_selected_kill: None,
            pip_visible: true,
            pip_expanded: false,
            pip_offset_from_br: Vec2::ZERO,
            viewport_height_hint: None,
        }
    }

    /// 注入外层可用高度提示，使回放画布在全屏时自动铺满、在滚动容器内保持健康比例
    pub(crate) fn set_viewport_height_hint(&mut self, height: Option<f32>) {
        self.viewport_height_hint = height;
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
        self.custom_target_rgb = settings
            .replay_custom_target_rgb
            .or(self.kovaaks_palette.target_rgb)
            .unwrap_or(DEFAULT_TARGET_RGB);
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
            if settings.replay_custom_target_rgb != Some(self.custom_target_rgb) {
                settings.replay_custom_target_rgb = Some(self.custom_target_rgb);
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
                Some(self.custom_target_rgb),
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
            spatial_overlay_mode: self.spatial_overlay_mode,
            fpv_look_yaw_off: if self.playing { 0.0 } else { self.fpv_look_yaw_off },
            fpv_look_pitch_off: if self.playing { 0.0 } else { self.fpv_look_pitch_off },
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

    /// 复位 3D 暂停自由环顾偏移，回到玩家第一人称瞄准朝向
    fn reset_fpv_free_look(&mut self) {
        self.fpv_look_yaw_off = 0.0;
        self.fpv_look_pitch_off = 0.0;
    }

    /// 统一开始播放入口：任何触发播放的路径都自动回正自由环顾视角
    fn start_playing(&mut self) {
        self.playing = true;
        self.reset_fpv_free_look();
    }

    /// 对局切换时复位播放状态，避免沿用上一局的播放头
    fn sync_session(&mut self, dur_ms: f32, path: Option<&std::path::Path>) {
        if self.last_session.as_deref() != path {
            self.last_session = path.map(|p| p.to_path_buf());
            self.playhead_ms = 0.0;
            self.playing = false;
            self.reset_fpv_free_look();
            self.trace2d_zoom = 1.0;
            self.trace2d_center = None;
            self.trace2d_selected_kill = None;
        }
        self.playhead_ms = self.playhead_ms.clamp(0.0, dur_ms.max(0.0));
    }

    /// 对比基准切换时复位自由环顾，避免沿用上一基准的观察角度
    fn sync_compare_session(&mut self, compare: Option<&ReplaySequence>) {
        let key = compare.map(|s| s.sequence_id);
        if self.last_compare_key != key {
            self.last_compare_key = key;
            self.reset_fpv_free_look();
        }
    }

    #[inline]
    fn fpv_free_look_active(&self) -> bool {
        self.fpv_look_yaw_off.abs() > 1e-3 || self.fpv_look_pitch_off.abs() > 1e-3
    }

    /// 暂停态 3D 自由环顾下，单击画布不再触发播放开关：
    /// 该状态下单击可能只是双击回正的第一击，必须保持暂停且播放头不动。
    #[inline]
    fn canvas_click_toggles_play(&self) -> bool {
        !(self.mode == ReplayViewMode::Fpv && !self.playing && self.fpv_free_look_active())
    }

    /// 切换双局同播开关，并复位自由环顾（两栏画幅变化后旧观察角度不再对应）
    fn toggle_compare_sync(&mut self) {
        self.compare_sync_enabled = !self.compare_sync_enabled;
        self.reset_fpv_free_look();
    }

    /// 方向键逐帧定位：暂停播放并复位自由环顾
    fn step_playhead(&mut self, delta_ms: f32, dur_ms: f32) {
        self.playing = false;
        self.playhead_ms = (self.playhead_ms + delta_ms).clamp(0.0, dur_ms.max(0.0));
        self.reset_fpv_free_look();
    }

    /// 时间轴点击/拖动定位：暂停播放并复位自由环顾
    fn seek_timeline(&mut self, t_ms: f32, dur_ms: f32) {
        self.playhead_ms = t_ms.clamp(0.0, dur_ms.max(0.0));
        self.playing = false;
        self.reset_fpv_free_look();
    }

    /// 定位到开火前 600 毫秒，按四分之一速度开始播放。
    pub(crate) fn jump_to_shot_slowmo(
        &mut self,
        id: u32,
        report: &AiCoachSessionReport,
        replay: &ReplaySequence,
    ) {
        if let Some(t) = replay.shot_time_ms(id, report) {
            self.trace2d_selected_kill = None;
            self.playhead_ms = (t - 600.0).max(0.0);
            self.speed_idx = 0;
            self.start_playing();
        }
    }

    fn toggle_play(&mut self, dur_ms: f32) {
        if self.playing {
            self.playing = false;
        } else {
            if self.playhead_ms >= dur_ms - 1.0 {
                self.playhead_ms = 0.0;
            }
            self.start_playing();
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
        self.trace2d_selected_kill = None;
        self.playhead_ms = (t as f32 - lead_ms).max(0.0);
        if force_slow {
            self.speed_idx = 0;
        }
        self.start_playing();
    }

    fn handle_keyboard_shortcuts(&mut self, ui: &egui::Ui, step_ms: f32, dur_ms: f32) {
        if ui.ctx().wants_keyboard_input() {
            return;
        }
        let step = step_ms.max(1.0);
        let dur = dur_ms.max(0.0);
        let mut step_delta = None;
        ui.input(|i| {
            if i.key_pressed(egui::Key::Space) {
                self.toggle_play(dur);
            }
            let mult = if i.modifiers.shift { 10.0 } else { 1.0 };
            if i.key_pressed(egui::Key::ArrowLeft) {
                step_delta = Some(-step * mult);
            }
            if i.key_pressed(egui::Key::ArrowRight) {
                step_delta = Some(step * mult);
            }
        });
        if let Some(delta) = step_delta {
            self.step_playhead(delta, dur);
        }
    }

    fn advance(&mut self, ui: &egui::Ui, dur_ms: f32, loop_range: Option<(f32, f32)>) {
        if !self.playing {
            return;
        }
        let dt = ui.input(|i| i.stable_dt).min(0.05);
        self.playhead_ms += dt * 1000.0 * self.speed();
        if let Some((ks, ke)) = loop_range {
            if self.playhead_ms >= ke {
                self.playhead_ms = ks;
            }
        } else {
            let dur = dur_ms.max(0.0);
            if self.playhead_ms >= dur {
                self.playhead_ms = dur;
                self.playing = false;
            }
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
        self.sync_compare_session(ctx_state.compare_replay);
        if let Some(id) = ctx_state.requested_replay_shot.take() {
            self.jump_to_shot_slowmo(id, report, seq);
        }
        self.handle_keyboard_shortcuts(ui, step_ms, effective_dur_ms);
        let selected_kill_seg = if self.mode == ReplayViewMode::Trace2D {
            self.trace2d_selected_kill.and_then(|kidx| {
                seq.trace_2d_kills
                    .iter()
                    .find(|k| k.kill_idx == kidx)
                    .copied()
            })
        } else {
            None
        };
        let loop_range = selected_kill_seg.map(|k| (k.start_ms, k.end_ms));
        self.advance(ui, effective_dur_ms, loop_range);

        let now_secs = ui.input(|i| i.time);
        let panel_top_y = ui.cursor().top();

        // ---- 顶部工具栏（使用普通 Frame 而非 TopBottomPanel::show_inside，严格遵守外层 ScrollArea 裁剪） ----
        egui::Frame::none()
            .fill(palette::BG_PANEL)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(10.0, 6.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);

                    if pill(ui, self.mode == ReplayViewMode::Fpv, tr(lang, "3D 第一人称", "3D FPV"))
                        .clicked()
                    {
                        self.mode = ReplayViewMode::Fpv;
                    }
                    if pill(
                        ui,
                        self.mode == ReplayViewMode::Trace2D,
                        tr(lang, "2D 轨迹", "2D Trace"),
                    )
                    .clicked()
                    {
                        self.mode = ReplayViewMode::Trace2D;
                        self.reset_fpv_free_look();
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
                            self.toggle_compare_sync();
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

                    for (time, speed, label, col) in [
                        (
                            seq.performance.peak,
                            2,
                            tr(lang, "🔥 最佳 5s", "🔥 Best 5s"),
                            palette::GREEN,
                        ),
                        (
                            seq.performance.low,
                            1,
                            tr(lang, "⚠ 最差 5s", "⚠ Worst 5s"),
                            palette::AMBER,
                        ),
                    ] {
                        if let Some(t) = time {
                            let btn = egui::Button::new(
                                RichText::new(label).size(11.5).bold().color(col),
                            )
                            .fill(palette::tint(col, 28))
                            .stroke(Stroke::new(1.0, palette::tint(col, 130)))
                            .rounding(Rounding::same(6.0));
                            if ui.add(btn).clicked() {
                                self.trace2d_selected_kill = None;
                                self.playhead_ms = t;
                                self.speed_idx = speed;
                                self.start_playing();
                            }
                        }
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
                    if self.mode == ReplayViewMode::Fpv {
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

                        // 全对局 3D 射击热点叠加开关（关 / 空枪 / 全射）
                        if pill(
                            ui,
                            self.spatial_overlay_mode != SpatialOverlayMode::Off,
                            self.spatial_overlay_mode.button_label(lang),
                        )
                        .on_hover_text(tr(
                            lang,
                            "在 3D 靶室空间内叠加本局射击热点（默认关，可切仅空枪或全部射击）",
                            "Overlay session shot spots in 3D space (OFF / Misses / All Shots)",
                        ))
                        .clicked()
                        {
                            self.spatial_overlay_mode = self.spatial_overlay_mode.next();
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
                                "默认同步用户 KovaaK's 墙/地/天/目标颜色，点击可切换为单独自定义颜色",
                                "Defaults to your KovaaK's wall/floor/sky/target palette; click for custom colors"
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
                            ui.label(
                                RichText::new(tr(lang, "目标", "Target"))
                                    .size(10.0)
                                    .color(palette::TEXT_MUTED),
                            );
                            ui.color_edit_button_srgb(&mut self.custom_target_rgb);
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
                                self.custom_target_rgb =
                                    self.kovaaks_palette.target_rgb.unwrap_or(DEFAULT_TARGET_RGB);
                            }
                        }

                        // FOV：单按钮循环 90 → 103 → 120°
                        if pill(ui, false, &format!("FOV {:.0}°", self.hfov())).clicked() {
                            self.fov_idx = (self.fov_idx + 1) % FOV_STEPS.len();
                        }
                    } else {
                        // RefleK's 2D 轨迹专属工具栏
                        let scope_label = match self.trace2d_trail_scope {
                            Trace2DTrailScope::Full => tr(lang, "路径:完整", "Trail:Full"),
                            Trace2DTrailScope::Last2s => tr(lang, "路径:2s", "Trail:2s"),
                            Trace2DTrailScope::ShortWindow => tr(lang, "路径:短尾迹", "Trail:Short"),
                        };
                        if pill(
                            ui,
                            self.trace2d_trail_scope != Trace2DTrailScope::Last2s,
                            scope_label,
                        )
                        .on_hover_text(tr(
                            lang,
                            "切换 2D 轨迹时间窗（随时间渐隐淡出：最近 2 秒 / 短尾迹 / 完整路径）",
                            "Cycle 2D trace trail window with time fade-out (Last 2s / Short / Full)",
                        ))
                        .clicked()
                        {
                            self.trace2d_trail_scope = match self.trace2d_trail_scope {
                                Trace2DTrailScope::Full => Trace2DTrailScope::Last2s,
                                Trace2DTrailScope::Last2s => Trace2DTrailScope::ShortWindow,
                                Trace2DTrailScope::ShortWindow => Trace2DTrailScope::Full,
                            };
                        }

                        if self.trace2d_trail_scope == Trace2DTrailScope::ShortWindow {
                            let trail_label = format!(
                                "{} {}ms",
                                tr(lang, "尾迹", "Tail"),
                                self.trail_ms() as i32
                            );
                            if pill(ui, false, &trail_label).clicked() {
                                self.trail_idx = (self.trail_idx + 1) % TRAIL_STEPS.len();
                            }
                        }

                        let follow_label = if self.trace2d_auto_follow {
                            tr(lang, "👁 跟随", "👁 Follow")
                        } else {
                            tr(lang, "👁 静态", "👁 Static")
                        };
                        if pill(ui, self.trace2d_auto_follow, follow_label)
                            .on_hover_text(tr(
                                lang,
                                "切换视角跟随当前准星移动或保持静态全局视角",
                                "Toggle camera follow cursor vs static overview",
                            ))
                            .clicked()
                        {
                            self.trace2d_auto_follow = !self.trace2d_auto_follow;
                        }

                        let targets_label = if self.trace2d_show_targets {
                            tr(lang, "⭕ 目标:开", "⭕ Targets:ON")
                        } else {
                            tr(lang, "⭕ 目标:关", "⭕ Targets:OFF")
                        };
                        if pill(ui, self.trace2d_show_targets, targets_label)
                            .on_hover_text(tr(
                                lang,
                                "显示或隐藏 3D 靶标在 2D 角度平面上的半透明投影圈",
                                "Toggle translucent 3D target projections in 2D trace view",
                            ))
                            .clicked()
                        {
                            self.trace2d_show_targets = !self.trace2d_show_targets;
                        }

                        let click_label = match self.trace2d_click_mode {
                            Trace2DClickMode::All => tr(lang, "● 标记:全部", "● Marks:All"),
                            Trace2DClickMode::KillsAndMisses => {
                                tr(lang, "● 标记:杀/空", "● Marks:Kill/Miss")
                            }
                            Trace2DClickMode::None => tr(lang, "● 标记:关", "● Marks:OFF"),
                        };
                        if pill(
                            ui,
                            self.trace2d_click_mode != Trace2DClickMode::None,
                            click_label,
                        )
                        .clicked()
                        {
                            self.trace2d_click_mode = match self.trace2d_click_mode {
                                Trace2DClickMode::All => Trace2DClickMode::KillsAndMisses,
                                Trace2DClickMode::KillsAndMisses => Trace2DClickMode::None,
                                Trace2DClickMode::None => Trace2DClickMode::All,
                            };
                        }

                        let color_label = match self.trace2d_color_mode {
                            Trace2DColorMode::RefleksBlueRed => {
                                tr(lang, "🎨 蓝红渐变", "🎨 Blue→Red")
                            }
                            Trace2DColorMode::VelocityHeat => {
                                tr(lang, "🎨 速度热力", "🎨 Velocity")
                            }
                        };
                        if pill(
                            ui,
                            self.trace2d_color_mode == Trace2DColorMode::VelocityHeat,
                            color_label,
                        )
                        .clicked()
                        {
                            self.trace2d_color_mode = match self.trace2d_color_mode {
                                Trace2DColorMode::RefleksBlueRed => Trace2DColorMode::VelocityHeat,
                                Trace2DColorMode::VelocityHeat => Trace2DColorMode::RefleksBlueRed,
                            };
                        }

                        let guide_label = if self.show_next_kill_line {
                            tr(lang, "🎯 目标连线:开", "🎯 Target Line:ON")
                        } else {
                            tr(lang, "🎯 目标连线:关", "🎯 Target Line:OFF")
                        };
                        if pill(ui, self.show_next_kill_line, guide_label).clicked() {
                            self.show_next_kill_line = !self.show_next_kill_line;
                        }

                        let pip_label = if self.pip_visible {
                            tr(lang, "🔍 微距窗:开", "🔍 Micro PiP:ON")
                        } else {
                            tr(lang, "🔍 微距窗:关", "🔍 Micro PiP:OFF")
                        };
                        if pill(ui, self.pip_visible, pip_label)
                            .on_hover_text(tr(
                                lang,
                                "显示或隐藏右下角可拖动的靶面微距悬浮小窗",
                                "Show or hide the draggable Target Micro PiP window",
                            ))
                            .clicked()
                        {
                            self.pip_visible = !self.pip_visible;
                        }

                        if pill(ui, false, tr(lang, "↺ 复位", "↺ Reset"))
                            .on_hover_text(tr(
                                lang,
                                "重置 2D 缩放与平移视角并取消击杀高亮",
                                "Reset 2D zoom, pan, and kill highlight",
                            ))
                            .clicked()
                        {
                            self.trace2d_zoom = 1.0;
                            self.trace2d_center = None;
                            self.trace2d_auto_follow = false;
                            self.trace2d_selected_kill = None;
                        }
                    }
                });
            });
        ui.add_space(4.0);

        // ---- 问题枪一键 0.25× 慢放条（仅本局存在可回放问题枪时显示）----
        if !ctx_state.is_aggregated_view {
            if let Some(issue) = ctx_state.insights.and_then(|ins| ins.issues.first()) {
                let playable_ids: Vec<u32> = issue
                    .example_shots
                    .iter()
                    .copied()
                    .filter(|&id| seq.shot_time_ms(id, report).is_some())
                    .take(3)
                    .collect();
                if !playable_ids.is_empty() {
                    let mut jump_id: Option<u32> = None;
                    egui::Frame::none()
                        .fill(palette::tint(palette::AMBER, 22))
                        .stroke(Stroke::new(1.0, palette::tint(palette::AMBER, 90)))
                        .rounding(Rounding::same(10.0))
                        .inner_margin(Margin::symmetric(10.0, 5.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                                ui.label(
                                    RichText::new(format!("▲ {}", issue.title))
                                        .size(11.5)
                                        .bold()
                                        .color(palette::AMBER),
                                );
                                for id in playable_ids {
                                    let btn_lbl = format!(
                                        "{} #{id}",
                                        tr(lang, "▶ 0.25× 慢放问题枪", "▶ 0.25× Slow-mo")
                                    );
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(btn_lbl)
                                                    .size(11.5)
                                                    .bold()
                                                    .color(palette::AMBER),
                                            )
                                            .fill(palette::tint(palette::AMBER, 34))
                                            .stroke(Stroke::new(
                                                1.0,
                                                palette::tint(palette::AMBER, 130),
                                            ))
                                            .rounding(Rounding::same(6.0)),
                                        )
                                        .clicked()
                                    {
                                        jump_id = Some(id);
                                    }
                                }
                            });
                        });
                    ui.add_space(4.0);
                    if let Some(id) = jump_id {
                        self.jump_to_shot_slowmo(id, report, seq);
                    }
                }
            }
        }

        // ---- 中央画布（3D FPV / RefleK's 2D 轨迹 + 右下角靶面微距悬浮小窗）----
        let top_used_h = (ui.cursor().top() - panel_top_y).max(0.0);
        let has_2d_kill_strip = self.mode == ReplayViewMode::Trace2D && !seq.trace_2d_kills.is_empty();
        let bottom_needed_h = TIMELINE_HEIGHT + if has_2d_kill_strip { 38.0 } else { 0.0 } + 10.0;
        let avail_w = ui.available_width().max(64.0);
        let min_canvas_h = (avail_w * 9.0 / 16.0).clamp(260.0, 440.0);
        let outer_h = self
            .viewport_height_hint
            .unwrap_or_else(|| ui.available_height().max(320.0));
        let fit_canvas_h = (outer_h - top_used_h - bottom_needed_h).max(0.0);
        let canvas_h = fit_canvas_h.max(min_canvas_h);

        let vis_cfg = self.visual_config();
        let canvas_bg = match self.mode {
            ReplayViewMode::Fpv => {
                Color32::from_rgb(vis_cfg.sky_rgb[0], vis_cfg.sky_rgb[1], vis_cfg.sky_rgb[2])
            }
            ReplayViewMode::Trace2D => palette::BG_CANVAS,
        };
        egui::Frame::none().fill(canvas_bg).show(ui, |ui| {
            let size = Vec2::new(avail_w, canvas_h);
            let (canvas, _) = ui.allocate_exact_size(size, Sense::hover());
            let painter = ui.painter_at(canvas);
            let main_resp = ui.interact(
                canvas,
                ui.id().with("replay_canvas_main"),
                Sense::click_and_drag(),
            );

            // 提前计算双栏视口矩形（供 2D 指针缩放定位与分屏渲染共用）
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

            // 2D 轨迹模式下的悬浮控件交互（Z 序高于主画布，严格隔离拖拽与点击）
            let zoom_badge_rect = Rect::from_min_size(
                Pos2::new(canvas.right() - 62.0, canvas.top() + 10.0),
                Vec2::new(52.0, 22.0),
            );
            let pip_header_h = 24.0_f32;
            let pip_target_side = if self.pip_expanded { 300.0 } else { 216.0 };
            let (pip_rect, clamped_pip_off) = compute_pip_rect(
                canvas,
                pip_target_side,
                pip_header_h,
                self.pip_offset_from_br,
            );
            if self.mode == ReplayViewMode::Trace2D && self.pip_visible {
                self.pip_offset_from_br = clamped_pip_off;
            }
            let pip_header_rect = Rect::from_min_max(
                pip_rect.left_top(),
                Pos2::new(pip_rect.right(), pip_rect.top() + pip_header_h),
            );
            let pip_close_rect = Rect::from_min_size(
                Pos2::new(pip_header_rect.right() - 24.0, pip_header_rect.top() + 2.0),
                Vec2::new(20.0, 20.0),
            );
            let pip_size_rect = Rect::from_min_size(
                Pos2::new(pip_close_rect.left() - 22.0, pip_header_rect.top() + 2.0),
                Vec2::new(20.0, 20.0),
            );
            let restore_rect = Rect::from_min_size(
                Pos2::new(
                    (canvas.right() - 122.0).max(canvas.left() + 6.0),
                    (canvas.bottom() - 38.0).max(canvas.top() + 6.0),
                ),
                Vec2::new(110.0, 26.0),
            );

            let mut pointer_in_overlay = false;
            let mut pip_dragging = false;
            let mut pip_hovered = false;
            // 自由环顾状态下单击可能只是双击回正的第一击：本次单击不得触发播放开关。
            let suppress_canvas_play_toggle = !self.canvas_click_toggles_play();

            if self.mode == ReplayViewMode::Trace2D {
                let pointer_pos = ui.input(|i| i.pointer.hover_pos().or(i.pointer.interact_pos()));
                if let Some(pp) = pointer_pos {
                    if zoom_badge_rect.contains(pp) {
                        pointer_in_overlay = true;
                    }
                    let overlay = if self.pip_visible {
                        pip_rect
                    } else {
                        restore_rect
                    };
                    if overlay.contains(pp) {
                        pointer_in_overlay = true;
                    }
                }

                let zoom_resp = ui.interact(
                    zoom_badge_rect,
                    ui.id().with("trace2d_zoom_badge"),
                    Sense::click(),
                );
                if zoom_resp.clicked() {
                    self.trace2d_zoom = 1.0;
                    self.trace2d_center = None;
                }

                if self.pip_visible {
                    let pip_resp = ui.interact(
                        pip_rect,
                        ui.id().with("replay_pip_window"),
                        Sense::click_and_drag(),
                    );
                    let size_resp = ui.interact(
                        pip_size_rect,
                        ui.id().with("replay_pip_size_btn"),
                        Sense::click(),
                    );
                    let close_resp = ui.interact(
                        pip_close_rect,
                        ui.id().with("replay_pip_close_btn"),
                        Sense::click(),
                    );

                    if size_resp.clicked() {
                        self.pip_expanded = !self.pip_expanded;
                    } else if close_resp.clicked() {
                        self.pip_visible = false;
                    } else if pip_resp.double_clicked()
                        && pointer_pos
                            .map(|p| pip_header_rect.contains(p))
                            .unwrap_or(false)
                    {
                        self.pip_offset_from_br = Vec2::ZERO;
                    }

                    if pip_resp.dragged() {
                        pip_dragging = true;
                        let (_, new_off) = compute_pip_rect(
                            canvas,
                            pip_target_side,
                            pip_header_h,
                            self.pip_offset_from_br + pip_resp.drag_delta(),
                        );
                        self.pip_offset_from_br = new_off;
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    } else if pip_resp.hovered() {
                        pip_hovered = true;
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                    }
                } else {
                    let restore_resp = ui.interact(
                        restore_rect,
                        ui.id().with("replay_pip_restore_btn"),
                        Sense::click(),
                    );
                    if restore_resp.clicked() {
                        self.pip_visible = true;
                    }
                }

                // 主 2D 轨迹画布交互：滚轮围绕指针缩放 / 左键拖拽平移 / 双击复位
                if !pointer_in_overlay && !pip_dragging {
                    let active_bounds = if dual_active {
                        compare_seq
                            .map(|c| TraceBounds2D::merge(seq.trace_2d_bounds, c.trace_2d_bounds))
                            .unwrap_or(seq.trace_2d_bounds)
                    } else {
                        seq.trace_2d_bounds
                    };
                    let active_view = if dual_active {
                        if pointer_pos.map(|p| right_view.contains(p)).unwrap_or(false) {
                            right_view
                        } else {
                            left_view
                        }
                    } else {
                        canvas
                    };

                    let scroll_y = ui.input(|i| {
                        if i.raw_scroll_delta.y.abs() > 0.01 {
                            i.raw_scroll_delta.y
                        } else {
                            i.smooth_scroll_delta.y
                        }
                    });
                    if scroll_y.abs() > 0.01 {
                        if let Some(pp) = pointer_pos {
                            if canvas.contains(pp) {
                                let old_scale = trace_fit_scale(
                                    active_view.width(),
                                    active_view.height(),
                                    active_bounds,
                                    self.trace2d_zoom,
                                );
                                let new_zoom = (self.trace2d_zoom * 1.0018_f32.powf(scroll_y))
                                    .clamp(0.2, 40.0);
                                let new_scale = trace_fit_scale(
                                    active_view.width(),
                                    active_view.height(),
                                    active_bounds,
                                    new_zoom,
                                );
                                let cur_center = if self.trace2d_auto_follow {
                                    seq.sample_trace_2d_at(self.playhead_ms)
                                        .map(|p| [p.x, p.y])
                                        .unwrap_or([active_bounds.cx, active_bounds.cy])
                                } else {
                                    self.trace2d_center
                                        .unwrap_or([active_bounds.cx, active_bounds.cy])
                                };
                                let scr_c = active_view.center();
                                let data_x = cur_center[0] + (pp.x - scr_c.x) / old_scale;
                                let data_y = cur_center[1] + (pp.y - scr_c.y) / old_scale;
                                self.trace2d_center = Some([
                                    data_x - (pp.x - scr_c.x) / new_scale,
                                    data_y - (pp.y - scr_c.y) / new_scale,
                                ]);
                                self.trace2d_zoom = new_zoom;
                            }
                        }
                    }

                    if main_resp.dragged() {
                        self.trace2d_auto_follow = false;
                        let scale = trace_fit_scale(
                            active_view.width(),
                            active_view.height(),
                            active_bounds,
                            self.trace2d_zoom,
                        );
                        let mut c = self
                            .trace2d_center
                            .unwrap_or([active_bounds.cx, active_bounds.cy]);
                        let delta = main_resp.drag_delta();
                        c[0] -= delta.x / scale;
                        c[1] -= delta.y / scale;
                        self.trace2d_center = Some(c);
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    } else if main_resp.double_clicked() {
                        self.trace2d_zoom = 1.0;
                        self.trace2d_center = None;
                    }
                }
            } else if !self.playing {
                // 暂停态 3D 自由环顾：拖拽必须在有效 3D 视口内起手（避开双栏标题、分隔线与超宽留边），双击回正
                let fpv_rect = fit_fpv_viewport_aspect(canvas);
                let pointer_in_fpv_content =
                    ui.input(|i| i.pointer.interact_pos()).is_some_and(|pp| {
                        fpv_view_contains(pp, dual_active, fpv_rect, left_view, right_view)
                    });
                let press_in_fpv_content =
                    ui.input(|i| i.pointer.press_origin()).is_some_and(|p0| {
                        fpv_view_contains(p0, dual_active, fpv_rect, left_view, right_view)
                    });
                if press_in_fpv_content && pointer_in_fpv_content && main_resp.dragged() {
                    let delta = main_resp.drag_delta();
                    self.fpv_look_yaw_off = wrap_angle_180(self.fpv_look_yaw_off + delta.x * 0.25);
                    self.fpv_look_pitch_off =
                        (self.fpv_look_pitch_off - delta.y * 0.25).clamp(-160.0, 160.0);
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                } else if pointer_in_fpv_content && main_resp.double_clicked() {
                    self.reset_fpv_free_look();
                }
            }

            // 准备 2D 绘制配置快照
            let trace2d_cfg = Trace2DVisualConfig {
                trail_scope: self.trace2d_trail_scope,
                trail_window_ms: self.trail_ms(),
                auto_follow: self.trace2d_auto_follow,
                click_mode: self.trace2d_click_mode,
                show_targets: self.trace2d_show_targets,
                color_mode: self.trace2d_color_mode,
                show_next_kill_line: self.show_next_kill_line,
                zoom: self.trace2d_zoom,
                static_center: self.trace2d_center,
                selected_kill: selected_kill_seg,
            };

            if dual_active {
                if let Some(cmp_seq) = compare_seq {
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

                    let merged_2d_bounds =
                        TraceBounds2D::merge(seq.trace_2d_bounds, cmp_seq.trace_2d_bounds);

                    let left_t = self.playhead_ms.min(seq.duration_ms as f32);
                    if let Some(frame) = seq.sample_at(left_t) {
                        match self.mode {
                            ReplayViewMode::Fpv => paint_fpv_fitted(
                                &painter,
                                left_view,
                                canvas_bg,
                                seq,
                                &frame,
                                self.trail_ms(),
                                self.hfov(),
                                vis_cfg,
                                now_secs,
                                lang,
                            ),
                            ReplayViewMode::Trace2D => {
                                let left_clip = painter.with_clip_rect(left_view);
                                paint_refleks_2d_trace(
                                    &left_clip,
                                    left_view,
                                    seq,
                                    &frame,
                                    merged_2d_bounds,
                                    trace2d_cfg,
                                    lang,
                                );
                            }
                        }
                    }

                    let right_t = self.playhead_ms.min(cmp_seq.duration_ms as f32);
                    if let Some(frame) = cmp_seq.sample_at(right_t) {
                        match self.mode {
                            ReplayViewMode::Fpv => paint_fpv_fitted(
                                &painter,
                                right_view,
                                canvas_bg,
                                cmp_seq,
                                &frame,
                                self.trail_ms(),
                                self.hfov(),
                                vis_cfg,
                                now_secs,
                                lang,
                            ),
                            ReplayViewMode::Trace2D => {
                                let right_clip = painter.with_clip_rect(right_view);
                                let mut cmp_cfg = trace2d_cfg;
                                cmp_cfg.selected_kill = None;
                                paint_refleks_2d_trace(
                                    &right_clip,
                                    right_view,
                                    cmp_seq,
                                    &frame,
                                    merged_2d_bounds,
                                    cmp_cfg,
                                    lang,
                                );
                            }
                        }
                    }
                }
            } else {
                if let Some(frame) = seq.sample_at(self.playhead_ms) {
                    match self.mode {
                        ReplayViewMode::Fpv => paint_fpv_fitted(
                            &painter,
                            canvas,
                            canvas_bg,
                            seq,
                            &frame,
                            self.trail_ms(),
                            self.hfov(),
                            vis_cfg,
                            now_secs,
                            lang,
                        ),
                        ReplayViewMode::Trace2D => {
                            let clip = painter.with_clip_rect(canvas);
                            paint_refleks_2d_trace(
                                &clip,
                                canvas,
                                seq,
                                &frame,
                                seq.trace_2d_bounds,
                                trace2d_cfg,
                                lang,
                            );
                        }
                    }
                }
            }

            // 2D 轨迹模式顶层悬浮元素：右上角缩放胶囊 + 右下角可拖动靶面微距小窗
            if self.mode == ReplayViewMode::Trace2D {
                let zoom_fill = palette::tint(Color32::from_rgb(24, 24, 28), 215);
                painter.rect_filled(zoom_badge_rect, Rounding::same(8.0), zoom_fill);
                painter.rect_stroke(
                    zoom_badge_rect,
                    Rounding::same(8.0),
                    Stroke::new(1.0, palette::BORDER_STRONG),
                );
                painter.text(
                    zoom_badge_rect.center(),
                    Align2::CENTER_CENTER,
                    format!("{:.0}%", self.trace2d_zoom * 100.0),
                    FontId::monospace(10.5),
                    palette::TEXT_SECONDARY,
                );

                if self.pip_visible {
                    let cur_t = self.playhead_ms.min(seq.duration_ms as f32);
                    if let Some(frame) = seq.sample_at(cur_t) {
                        paint_pip_target_micro_window(
                            &painter,
                            pip_rect,
                            pip_header_rect,
                            pip_size_rect,
                            pip_close_rect,
                            seq,
                            &frame,
                            self.trail_ms(),
                            vis_cfg,
                            self.pip_expanded,
                            pip_dragging || pip_hovered,
                            lang,
                        );
                    }
                } else {
                    painter.rect_filled(restore_rect, Rounding::same(13.0), palette::BG_PANEL);
                    painter.rect_stroke(
                        restore_rect,
                        Rounding::same(13.0),
                        Stroke::new(1.0, palette::BORDER_STRONG),
                    );
                    painter.text(
                        restore_rect.center(),
                        Align2::CENTER_CENTER,
                        tr(lang, "🎯 靶面微距", "🎯 Micro PiP"),
                        FontId::proportional(10.5),
                        palette::TEXT_PRIMARY,
                    );
                }
            }

            // 单击画布切换播放（不干扰拖拽、悬浮小窗交互与自由环顾双击回正）
            if main_resp.clicked()
                && !suppress_canvas_play_toggle
                && !pointer_in_overlay
                && !pip_dragging
            {
                self.toggle_play(effective_dur_ms);
            }
        });

        ui.add_space(4.0);

        // ---- 2D 轨迹底部击杀路径分析条（仅 2D 轨迹模式且存在击杀时显示） ----
        if self.mode == ReplayViewMode::Trace2D && !seq.trace_2d_kills.is_empty() {
            self.render_trace2d_kill_strip(ui, seq, lang);
            ui.add_space(4.0);
        }

        // ---- 底部 CS2 Demo 风格事件时间轴 ----
        egui::Frame::none()
            .fill(palette::BG_PANEL)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(10.0, 6.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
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

                // 拖动 / 点击定位（暂停播放并复位自由环顾，避免沿用旧观察角度）
                if scrub_resp.dragged() || scrub_resp.clicked() {
                    if let Some(pos) = scrub_resp.interact_pointer_pos() {
                        let track = timeline_track_rect(scrub_resp.rect);
                        let frac =
                            ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
                        self.seek_timeline(frac * effective_dur_ms, effective_dur_ms);
                        if let Some((ks, ke)) = loop_range {
                            if self.playhead_ms < ks - 10.0 || self.playhead_ms > ke + 10.0 {
                                self.trace2d_selected_kill = None;
                            }
                        }
                        ui.ctx().request_repaint();
                    }
                }

                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);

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
                        ui.ctx().request_repaint();
                    }
                    let bottom_play_text = if self.playing {
                        tr(lang, "⏸ 暂停", "⏸ Pause")
                    } else {
                        tr(lang, "▶ 播放", "▶ Play")
                    };
                    if pill(ui, self.playing, bottom_play_text).clicked() {
                        self.toggle_play(effective_dur_ms);
                        ui.ctx().request_repaint();
                    }
                    if pill(ui, false, miss_next).clicked() {
                        self.jump_to_event(seq, KIND_MISS, true, MISS_LEAD_MS, true);
                        ui.ctx().request_repaint();
                    }
                    if pill(ui, false, kill_prev).clicked() {
                        self.jump_to_event(seq, KIND_KILL, false, MISS_LEAD_MS, false);
                        ui.ctx().request_repaint();
                    }
                    if pill(ui, false, kill_next).clicked() {
                        self.jump_to_event(seq, KIND_KILL, true, MISS_LEAD_MS, false);
                        ui.ctx().request_repaint();
                    }
                });

                ui.add_space(3.0);
                let counts = |ui: &mut egui::Ui| {
                    let ic = &report.session_meta.integrity_check;
                    // 合并成击杀的命中不再有独立刻度。整局统计始终从主报告取值。
                    let (hits, fired) = if ic.official_shots_fired > 0 || ic.perf_file_matched {
                        (ic.official_shots_hit, ic.official_shots_fired)
                    } else {
                        (ic.telemetry_shots_hit, ic.telemetry_shots_fired)
                    };
                    let text = RichText::new(format!(
                        "{} {} · {} {} · {} {}",
                        tr(lang, "命中", "Hit"),
                        hits,
                        tr(lang, "空枪", "Miss"),
                        fired.saturating_sub(hits),
                        tr(lang, "击杀", "Kill"),
                        report.overall_summary.kills_total,
                    ))
                    .size(10.0)
                    .color(palette::TEXT_PRIMARY);
                    ui.add(egui::Label::new(text).extend()).on_hover_text(tr(
                        lang,
                        "统计覆盖整局，回放仅标出可定位的事件。",
                        "Totals cover the entire run. Only locatable events appear on the timeline.",
                    ));
                };
                let legend = |ui: &mut egui::Ui| {
                    if seq.performance.segments.is_empty() {
                        return;
                    }
                    ui.horizontal(|ui| {
                        let (swatch_rect, _) =
                            ui.allocate_exact_size(Vec2::new(10.0, 7.0), Sense::hover());
                        ui.painter().rect_filled(
                            swatch_rect,
                            1.5,
                            palette::tint(palette::accent(), 60),
                        );
                        ui.painter().line_segment(
                            [swatch_rect.left_top(), swatch_rect.right_top()],
                            Stroke::new(1.5, palette::accent()),
                        );
                        let perf_help = if seq.performance.is_beam {
                            tr(
                                lang,
                                "表现曲线（跟枪）：以当前时刻为中心、前后各 1 秒（总宽 2 秒）三角加权计算的实时在靶率（0%–100% 真实比例，边界自动校正铺满全程）。\n工具栏「最佳 5s / 最差 5s」仍按完整 5 秒窗口定位。",
                                "Perf curve (Tracking): Centered ±1s (2s wide) triangular-weighted on-target ratio (0%–100% true scale, boundary-normalized across the full timeline).\nToolbar 'Best 5s / Worst 5s' still locates full 5-second windows.",
                            )
                        } else {
                            tr(
                                lang,
                                "表现曲线（点击）：以当前时刻为中心、前后各 1.5 秒（总宽 3 秒）三角加权计算的净得分速率（命中 +1、空枪 -0.5）。局内相对缩放，轨道中线代表 0 分/秒（上半区正收益、下半区负收益），边界自动校正铺满全程。\n工具栏「最佳 5s / 最差 5s」仍按完整 5 秒窗口定位。",
                                "Perf curve (Clicking): Centered ±1.5s (3s wide) triangular-weighted net score rate (Hit +1, Miss -0.5). Scaled relative to this run with the midline at 0/s (above = positive, below = negative), boundary-normalized across the full timeline.\nToolbar 'Best 5s / Worst 5s' still locates full 5-second windows.",
                            )
                        };
                        let label = RichText::new(tr(lang, "表现曲线", "Perf curve"))
                            .size(10.0)
                            .color(palette::TEXT_SECONDARY);
                        ui.add(egui::Label::new(label).extend())
                            .on_hover_text(perf_help);
                        crate::gui::glossary::help_badge_tooltip(ui, perf_help);
                    });
                };
                let hint = |ui: &mut egui::Ui, wrap: bool| {
                    let text = if let Some(e) = hovered_event.and_then(|idx| seq.events.get(idx)) {
                        RichText::new(format!(
                            "● {} @ {} (Tick #{})",
                            event_kind_label(e.event_kind, lang),
                            format_cs2_time_ms(e.t_offset_ms as f32),
                            seq.tick_at_ms(e.t_offset_ms as f32)
                        ))
                        .size(10.0)
                        .bold()
                        .color(event_kind_color(e.event_kind))
                    } else if let Some(ht) = hovered_time_ms {
                        let perf_txt = match seq.performance.value_at_ms(ht) {
                            Some(v) if seq.performance.is_beam => format!(
                                " · {} {:.0}%",
                                tr(lang, "在靶率", "On-target"),
                                v * 100.0
                            ),
                            Some(r) => format!(
                                " · {} {:+.1}/s",
                                tr(lang, "得分率", "Rate"),
                                r
                            ),
                            None => String::new(),
                        };
                        RichText::new(format!(
                            "{} {} · Tick #{}{}",
                            tr(lang, "预览时刻", "Preview"),
                            format_cs2_time_ms(ht),
                            seq.tick_at_ms(ht),
                            perf_txt
                        ))
                        .size(10.0)
                        .color(palette::TEXT_SECONDARY)
                    } else {
                        RichText::new(tr(
                            lang,
                            "Space 播放/暂停 · ←/→ 逐Tick步进 (Shift×10)",
                            "Space Play/Pause · ←/→ Step Tick (Shift×10)",
                        ))
                        .size(10.0)
                        .color(palette::TEXT_MUTED)
                    };
                    let label = egui::Label::new(text);
                    ui.add(if wrap { label.wrap() } else { label.extend() });
                };

                // 高按钮与说明文字分排，窄窗下提示独占整行，按实际宽度折行。
                let wide = ui.available_width() >= 560.0;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
                    counts(ui);
                    legend(ui);
                    if wide {
                        hint(ui, false);
                    }
                });
                if !wide {
                    ui.add_space(2.0);
                    hint(ui, true);
                }
            });
    }
}

// ============================================================================
// 双局并排分屏页眉栏 & 3D 第一人称视口
// ============================================================================

/// 单行像素级省略：若整串宽度不超过 `max_w` 直接返回；否则按字符边界二分查找
/// 能容纳 `prefix + "…"` 的最长前缀（保底保留 1 个字符）。
fn layout_single_line_ellipsized(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    color: Color32,
    max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    if max_w <= 0.0 || text.is_empty() {
        return painter.layout_no_wrap(String::new(), font, color);
    }
    let full = painter.layout_no_wrap(text.to_string(), font.clone(), color);
    if full.size().x <= max_w {
        return full;
    }
    let ellipsis = painter.layout_no_wrap("…".to_string(), font.clone(), color);
    if ellipsis.size().x > max_w {
        return painter.layout_no_wrap(String::new(), font, color);
    }
    if text.chars().count() <= 1 {
        return ellipsis;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        let g = painter.layout_no_wrap(candidate, font.clone(), color);
        if g.size().x <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push('…');
    painter.layout_no_wrap(out, font, color)
}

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
    let right_color = if ended {
        palette::AMBER
    } else {
        palette::TEXT_SECONDARY
    };
    let right_galley =
        painter.layout_no_wrap(right_text, FontId::monospace(10.5), right_color);
    let clock_w = right_galley.size().x;
    let avail_w = (rect.width() - clock_w - 28.0).max(0.0);
    let left_galley = layout_single_line_ellipsized(
        painter,
        &left_text,
        FontId::proportional(11.0),
        accent,
        avail_w,
    );

    if !left_galley.is_empty() {
        painter.galley(
            Pos2::new(rect.left() + 10.0, rect.center().y - left_galley.size().y * 0.5),
            left_galley,
            accent,
        );
    }
    painter.galley(
        Pos2::new(
            rect.right() - 10.0 - right_galley.size().x,
            rect.center().y - right_galley.size().y * 0.5,
        ),
        right_galley,
        right_color,
    );
}

// ============================================================================
// 3D 第一人称视口（含 KovaaK's 场景靶室、Aimlabs 渐变轨迹与下一击杀目标连线）
// ============================================================================

/// 防止超宽扁平窗口把 3D FPV 垂直视场压扁：当画布宽高比超过 2.10 时，
/// 在画布中央按 16:9 居中裁出有效 3D 视口，保证垂直 FOV 与目标比例正常。
fn fit_fpv_viewport_aspect(canvas: Rect) -> Rect {
    let w = canvas.width().max(1.0);
    let h = canvas.height().max(1.0);
    let max_aspect = 2.10_f32;
    if w / h > max_aspect {
        let target_w = (h * (16.0 / 9.0)).min(w);
        Rect::from_center_size(canvas.center(), Vec2::new(target_w, h))
    } else {
        canvas
    }
}

/// 判断指针/按下起点是否落在有效 3D 视口内（双栏时避开标题与中间分隔线，超宽时避开左右留边）。
fn fpv_view_contains(
    p: Pos2,
    dual_active: bool,
    single_view: Rect,
    left_view: Rect,
    right_view: Rect,
) -> bool {
    if dual_active {
        fit_fpv_viewport_aspect(left_view).contains(p)
            || fit_fpv_viewport_aspect(right_view).contains(p)
    } else {
        single_view.contains(p)
    }
}

/// 自由环顾角标文案：窄栏使用短文案，避免文字撑出胶囊或压住顶行 HUD。
fn free_look_badge_text(lang: UiLang, compact: bool) -> &'static str {
    if compact {
        tr(lang, "👁 自由环顾", "👁 Free Look")
    } else {
        tr(
            lang,
            "👁 自由环顾 · 拖拽旋转 · 双击/播放回正",
            "👁 Free Look · Drag to orbit · Double-click/Play to reset",
        )
    }
}

/// 绘制底部居中的自由环顾角标（自动换行并夹在视口内），返回实际胶囊矩形。
fn paint_free_look_badge(painter: &egui::Painter, rect: Rect, lang: UiLang) -> Rect {
    let compact = rect.width() < 420.0;
    let text = free_look_badge_text(lang, compact);
    let font = FontId::proportional(10.5);
    let max_text_w = (rect.width() - 36.0).max(60.0);
    let galley = painter.layout(text.to_string(), font, palette::TEXT_PRIMARY, max_text_w);
    let pill_w = (galley.size().x + 18.0).min((rect.width() - 12.0).max(60.0));
    let pill_h = (galley.size().y + 8.0).max(22.0);
    let center = Pos2::new(rect.center().x, rect.bottom() - 30.0 - pill_h * 0.5);
    let mut pill = Rect::from_center_size(center, Vec2::new(pill_w, pill_h));
    let min_x = rect.left() + 6.0;
    let max_x = rect.right() - 6.0;
    if pill.left() < min_x {
        pill = pill.translate(Vec2::new(min_x - pill.left(), 0.0));
    }
    if pill.right() > max_x {
        pill = pill.translate(Vec2::new(max_x - pill.right(), 0.0));
    }
    if pill.top() < rect.top() + 6.0 {
        pill = pill.translate(Vec2::new(0.0, rect.top() + 6.0 - pill.top()));
    }
    painter.rect_filled(
        pill,
        Rounding::same(11.0),
        palette::tint(Color32::from_rgb(15, 23, 42), 210),
    );
    painter.rect_stroke(
        pill,
        Rounding::same(11.0),
        Stroke::new(1.0, palette::tint(palette::accent(), 165)),
    );
    let clip = painter.with_clip_rect(pill.shrink(4.0));
    clip.galley(
        pill.center() - galley.size() * 0.5,
        galley,
        palette::TEXT_PRIMARY,
    );
    pill
}

/// 绘制单个已安全裁剪的 3D FPV 视口（含超宽扁平保护与柔和边框）
#[allow(clippy::too_many_arguments)]
fn paint_fpv_fitted(
    painter: &egui::Painter,
    outer_rect: Rect,
    canvas_bg: Color32,
    seq: &ReplaySequence,
    frame: &InterpolatedFrame,
    trail_ms: f32,
    hfov_deg: f32,
    vis_cfg: FpvVisualConfig,
    now_secs: f64,
    lang: UiLang,
) {
    let fpv_rect = fit_fpv_viewport_aspect(outer_rect);
    if fpv_rect.width() + 1.0 < outer_rect.width() {
        painter.rect_filled(outer_rect, Rounding::ZERO, palette::BG_ROOT);
        painter.rect_filled(fpv_rect, Rounding::ZERO, canvas_bg);
        let clip = painter.with_clip_rect(fpv_rect);
        paint_fpv(
            &clip, fpv_rect, seq, frame, trail_ms, hfov_deg, vis_cfg, now_secs, lang,
        );
        painter.rect_stroke(fpv_rect, Rounding::ZERO, Stroke::new(1.0, palette::BORDER));
    } else {
        let clip = painter.with_clip_rect(outer_rect);
        paint_fpv(
            &clip, outer_rect, seq, frame, trail_ms, hfov_deg, vis_cfg, now_secs, lang,
        );
    }
}

/// 计算当前帧仍应绘制的近期事件标记下标：
/// 仅剔除本栏本帧**实际绘制进视口**的热点事件；未入预算或被相机背向/裁剪剔除的热点仍保留近期标记。
fn recent_event_marker_indices(
    seq: &ReplaySequence,
    drawn_hotspots: &std::collections::HashSet<usize>,
    t_now: f32,
    trail_ms: f32,
) -> Vec<usize> {
    let window_ms = trail_ms.max(180.0);
    seq.events
        .iter()
        .enumerate()
        .filter_map(|(event_idx, e)| {
            if drawn_hotspots.contains(&event_idx) {
                return None;
            }
            let t = e.t_offset_ms as f32;
            (t <= t_now && t >= t_now - window_ms).then_some(event_idx)
        })
        .collect()
}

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
    let view_cam = if vis_cfg.fpv_look_yaw_off.abs() > 1e-3
        || vis_cfg.fpv_look_pitch_off.abs() > 1e-3
    {
        FpvViewCamera::from_frame_with_offset(
            frame,
            vis_cfg.fpv_look_yaw_off,
            vis_cfg.fpv_look_pitch_off,
        )
    } else {
        FpvViewCamera::from_frame(frame)
    };

    // 1. 填充天空/深景底色
    let sky_col = Color32::from_rgb(vis_cfg.sky_rgb[0], vis_cfg.sky_rgb[1], vis_cfg.sky_rgb[2]);
    painter.rect_filled(rect, 0.0, sky_col);

    // 2. 绘制 KovaaK's 3D 靶室背景（地面、天花板、四壁与 100cm 标准瓷砖网格）
    if vis_cfg.show_room_scene {
        if let Some(bounds) = seq.room_bounds {
            paint_kovaaks_3d_room(painter, rect, view_cam, hfov, &bounds, vis_cfg);
        }
    } else {
        // 极简天球经纬线模式
        paint_celestial_grid(painter, rect, view_cam, hfov);
    }

    // 2.5 全对局 3D 射击热点叠加（在房间之后、靶标之前绘制，保证靶体轮廓始终清晰）
    let drawn_hotspots = paint_spatial_heatmap_3d(
        painter,
        rect,
        &seq.spatial_overlay,
        view_cam,
        hfov,
        vis_cfg.spatial_overlay_mode,
    );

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
            view_cam,
            hfov,
            is_primary,
            is_next_kill,
            vis_cfg.target_override_rgb,
            now_secs,
        );
    }

    if !view_cam.is_free_look {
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

        // 7. 射击 / 击杀事件标记：只抑制本栏本帧实际绘制出的热点事件
        {
            let t_now = frame.t_ms;
            for event_idx in recent_event_marker_indices(seq, &drawn_hotspots, t_now, trail_ms) {
                let e = &seq.events[event_idx];
                let t = e.t_offset_ms as f32;
                let dir = direction_from_pitch_yaw(
                    e.pitch_centi_deg as f32 * 0.01,
                    e.yaw_centi_deg as f32 * 0.01,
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
        }

        // 8. 准星
        paint_crosshair(painter, rect.center(), 6.0, 2.0);
    } else {
        // 自由环顾角标：底部居中独立行，窄栏自动切短文案，避免遮挡顶行 HUD/场景名或越出胶囊
        paint_free_look_badge(painter, rect, lang);
    }

    // 9. HUD 读数与 Aimlabs 渐变色标图例
    paint_fpv_hud_and_legend(painter, rect, seq, frame, trail_ms, hfov, vis_cfg, lang);
}

/// 渲染与 KovaaK's 靶场一致的 3D 房间（地板、天花板、四壁面片及 100–200cm 瓷砖网格线）。
fn paint_kovaaks_3d_room(
    painter: &egui::Painter,
    rect: Rect,
    view_cam: FpvViewCamera,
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
            view_cam.pos,
            view_cam.pitch_deg,
            view_cam.yaw_deg,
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
            view_cam.pos,
            view_cam.pitch_deg,
            view_cam.yaw_deg,
            hfov,
            rect,
        ) {
            painter.line_segment([pa, pb], stroke);
        }
    };

    let wall_grid_col = palette::tint(
        Color32::from_rgb(
            vis.wall_rgb[0].saturating_add(28),
            vis.wall_rgb[1].saturating_add(32),
            vis.wall_rgb[2].saturating_add(40),
        ),
        115,
    );
    let floor_grid_col = palette::tint(
        Color32::from_rgb(
            vis.floor_rgb[0].saturating_add(26),
            vis.floor_rgb[1].saturating_add(30),
            vis.floor_rgb[2].saturating_add(38),
        ),
        125,
    );
    let corner_seam_stroke = Stroke::new(
        1.5,
        palette::tint(
            Color32::from_rgb(
                vis.wall_rgb[0].saturating_div(2),
                vis.wall_rgb[1].saturating_div(2),
                vis.wall_rgb[2].saturating_div(2),
            ),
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
    view_cam: FpvViewCamera,
    hfov: f32,
) {
    let project_dir = |pitch: f32, yaw: f32| -> Option<Pos2> {
        project_direction_to_screen(
            direction_from_pitch_yaw(pitch, yaw),
            view_cam.pitch_deg,
            view_cam.yaw_deg,
            hfov,
            rect,
        )
        .map(|(p, _)| p)
    };

    for pitch in (-60..=60).step_by(15) {
        let stroke = if pitch == 0 {
            Stroke::new(1.3, palette::tint(Color32::from_rgb(40, 78, 78), 150))
        } else {
            Stroke::new(1.0, palette::tint(Color32::from_rgb(30, 58, 78), 96))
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
        let stroke = Stroke::new(1.0, palette::tint(Color32::from_rgb(30, 58, 78), 92));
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
            let bg = painter.add(egui::Shape::Noop);
            let bounds = painter.text(
                mid,
                Align2::CENTER_BOTTOM,
                tag,
                FontId::proportional(9.5),
                line_col,
            );
            painter.set(bg, label_backdrop(bounds, 1.0));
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
    view_cam: FpvViewCamera,
    hfov: f32,
    is_primary: bool,
    is_next_kill: bool,
    target_override_rgb: Option<[u8; 3]>,
    now_secs: f64,
) {
    let project = |p: [f32; 3]| {
        project_world_to_screen(p, view_cam.pos, view_cam.pitch_deg, view_cam.yaw_deg, hfov, rect)
    };
    let (half_w, half_h) = collider_half_extent_cm(meta);

    let (fill_col, stroke_col) = if let Some([r, g, b]) = target_override_rgb {
        let luma = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
        let stroke = if luma >= 180.0 {
            Color32::from_rgb(
                r.saturating_sub(50),
                g.saturating_sub(50),
                b.saturating_sub(50),
            )
        } else {
            Color32::from_rgb(
                r.saturating_add(55),
                g.saturating_add(55),
                b.saturating_add(55),
            )
        };
        (palette::tint(Color32::from_rgb(r, g, b), 215), stroke)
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
                    view_cam.pos,
                    view_cam.pitch_deg,
                    view_cam.yaw_deg,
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
                palette::tint(Color32::WHITE, 36),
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

/// `.sce` 场景几何的显式降级提示文案（QA-BUG-003 返工）。
///
/// 生产链路（`src/gui/app.rs` → `ReplaySequence::map_status`）已把解析状态落到序列上，
/// 这里负责把它渲染成用户可见的提示；`Parsed` / `NotFound` 不提示。
fn scenario_map_degradation_hint(seq: &ReplaySequence, lang: UiLang) -> Option<String> {
    if !seq.map_is_degraded() {
        return None;
    }
    match seq.map_status {
        Some(ScenarioMapStatus::UnsupportedFormat) => Some(
            tr(
                lang,
                "无法读取场景几何，已使用自适应靶室",
                "No supported map geometry was found. Using the adaptive room.",
            )
            .to_string(),
        ),
        Some(ScenarioMapStatus::Empty) => Some(
            tr(
                lang,
                "⚠ 场景几何解析为空：3D 背景降级为自适应靶室",
                "⚠ Scenario geometry parsed empty: 3D background falls back to the adaptive room",
            )
            .to_string(),
        ),
        _ => None,
    }
}

// 背板仅覆盖标注，避免自定义浅色地图冲淡文字，事件淡出时同步降低不透明度。
pub(crate) fn replay_label_colors() -> (Color32, Color32) {
    let bg = palette::BG_CANVAS;
    (palette::tint(bg, 225), palette::contrast_text_on(bg))
}

fn label_backdrop(bounds: Rect, opacity: f32) -> egui::Shape {
    let (bg, _) = replay_label_colors();
    egui::Shape::rect_filled(
        bounds.expand2(Vec2::new(4.0, 2.0)),
        3.0,
        bg.linear_multiply(opacity.clamp(0.0, 1.0)),
    )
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
    let (_, ink) = replay_label_colors();
    let backdrop = |bounds| label_backdrop(bounds, 1.0);
    let left = Pos2::new(rect.left() + 12.0, rect.top() + 10.0);
    let mut left_bounds = Rect::NOTHING;
    let left_bg = painter.add(egui::Shape::Noop);
    let mut left_row1_w = 0.0_f32;
    if let Some(meta) = seq.target_meta(frame.primary_uid) {
        if let Some(pos) = frame.target_pos(frame.primary_uid) {
            let dist = dist3(pos, frame.cam_pos) / 100.0;
            let (hw, hh) = collider_half_extent_cm(meta);
            let kind_label = collider_label(meta.collider_kind, lang);
            let row1_galley = painter.layout_no_wrap(
                format!(
                    "{}  {:.2} m   R {:.0}cm / H {:.0}cm",
                    kind_label,
                    dist,
                    hw * 2.0,
                    hh * 2.0
                ),
                FontId::proportional(11.0),
                ink,
            );
            left_row1_w = row1_galley.size().x;
            left_bounds = Rect::from_min_size(left, row1_galley.size());
            painter.galley(
                Pos2::new(rect.left() + 12.0, rect.top() + 10.0),
                row1_galley,
                ink,
            );
        }
    }

    let row2_galley = painter.layout_no_wrap(
        format!(
            "{}  {} {:.0}°  trail {}ms",
            tr(lang, "第一人称", "FPV"),
            tr(lang, "水平 FOV", "HFOV"),
            hfov,
            trail_ms as i32
        ),
        FontId::proportional(10.0),
        ink,
    );
    let left_row2_w = row2_galley.size().x;
    left_bounds = left_bounds.union(Rect::from_min_size(left + Vec2::new(0.0, 18.0), row2_galley.size()));
    painter.set(left_bg, backdrop(left_bounds));
    painter.galley(
        Pos2::new(rect.left() + 12.0, rect.top() + 28.0),
        row2_galley,
        ink,
    );

    if seq.is_truncated_window {
        let hint_bg = painter.add(egui::Shape::Noop);
        let bounds = painter.text(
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
        painter.set(hint_bg, backdrop(bounds));
    }

    // `.sce` 场景几何的显式降级提示（QA-BUG-003 返工）：禁止把空几何静默当成「没有几何」
    let mut next_hud_y = rect.top() + 46.0;
    if seq.is_truncated_window {
        next_hud_y += 16.0;
    }
    if let Some(hint) = scenario_map_degradation_hint(seq, lang) {
        let hint_bg = painter.add(egui::Shape::Noop);
        let bounds = painter.text(
            Pos2::new(rect.left() + 12.0, next_hud_y),
            Align2::LEFT_TOP,
            hint,
            FontId::proportional(10.0),
            Color32::from_rgb(245, 158, 11),
        );
        painter.set(hint_bg, backdrop(bounds));
        next_hud_y += 16.0;
    }
    if vis_cfg.spatial_overlay_mode != SpatialOverlayMode::Off {
        let ov = &seq.spatial_overlay;
        let spot_tag = if ov.truncated_source {
            tr(lang, "当前回放片段热点", "Clip Shot Spots")
        } else {
            tr(lang, "射击热点", "Shot Spots")
        };
        let hint_bg = painter.add(egui::Shape::Noop);
        let bounds = painter.text(
            Pos2::new(rect.left() + 12.0, next_hud_y),
            Align2::LEFT_TOP,
            format!(
                "{} · {} {}/{}",
                spot_tag,
                tr(lang, "可定位", "Located"),
                ov.located_count,
                ov.total_events
            ),
            FontId::proportional(10.0),
            ink,
        );
        painter.set(hint_bg, backdrop(bounds));
    }

    let right_avail = (rect.width() - 36.0 - left_row1_w.max(left_row2_w)).max(0.0);
    let right_bg = painter.add(egui::Shape::Noop);
    let mut right_bounds = Rect::NOTHING;
    let scen_galley = layout_single_line_ellipsized(
        painter,
        &seq.scenario_name,
        FontId::proportional(11.0),
        ink,
        right_avail,
    );
    if !scen_galley.is_empty() {
        let pos = Pos2::new(rect.right() - 12.0 - scen_galley.size().x, rect.top() + 10.0);
        right_bounds = right_bounds.union(Rect::from_min_size(pos, scen_galley.size()));
        painter.galley(
            pos,
            scen_galley,
            ink,
        );
    }

    let right_row2_text = format!(
        "{:.0} Hz · {} {}",
        seq.sample_rate_hz(),
        seq.cam_keys.len(),
        tr(lang, "相机关键帧", "cam keys")
    );
    let right_row2_galley = layout_single_line_ellipsized(
        painter,
        &right_row2_text,
        FontId::proportional(10.0),
        ink,
        right_avail,
    );
    if !right_row2_galley.is_empty() {
        let pos = Pos2::new(rect.right() - 12.0 - right_row2_galley.size().x, rect.top() + 28.0);
        right_bounds = right_bounds.union(Rect::from_min_size(pos, right_row2_galley.size()));
        painter.galley(
            pos,
            right_row2_galley,
            ink,
        );
    }

    if right_bounds.is_positive() {
        painter.set(right_bg, backdrop(right_bounds));
    }

    let legend_bg = painter.add(egui::Shape::Noop);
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
    let (legend_long, legend_short) = match vis_cfg.trail_mode {
        TrailGradientMode::VelocityGradient => (
            tr(
                lang,
                "慢速跟枪 → 微调 → 高速甩枪 → 极限爆发 (连续速度渐变)",
                "Slow Track → Micro → Fast Flick → Peak Burst (Velocity Gradient)",
            ),
            tr(
                lang,
                "慢速 → 微调 → 甩枪 → 爆发",
                "Slow → Micro → Flick → Burst",
            ),
        ),
        TrailGradientMode::TimeRainbow => (
            tr(
                lang,
                "历史尾迹 → 当前准星 (Aimlabs 时间彩虹渐变)",
                "Older Trail → Current Crosshair (Aimlabs Time Gradient)",
            ),
            tr(lang, "旧尾迹 → 当前准星", "Older → Current"),
        ),
    };
    let legend_avail = (rect.right() - 12.0 - x).max(0.0);
    let legend_font = FontId::proportional(9.5);
    let full_legend = painter.layout_no_wrap(
        legend_long.to_string(),
        legend_font.clone(),
        ink,
    );
    let legend_galley = if full_legend.size().x <= legend_avail {
        full_legend
    } else {
        layout_single_line_ellipsized(
            painter,
            legend_short,
            legend_font,
            ink,
            legend_avail,
        )
    };
    let label_pos = Pos2::new(x, legend_y - legend_galley.size().y * 0.5);
    painter.set(legend_bg, backdrop(bar_rect.union(Rect::from_min_size(label_pos, legend_galley.size()))));
    if !legend_galley.is_empty() {
        painter.galley(
            label_pos,
            legend_galley,
            ink,
        );
    }
}

// ============================================================================
// RefleK's 风格 2D 轨迹回放 + 右下角可拖动靶面微距悬浮小窗（PiP）
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct Trace2DVisualConfig {
    trail_scope: Trace2DTrailScope,
    trail_window_ms: f32,
    auto_follow: bool,
    click_mode: Trace2DClickMode,
    show_targets: bool,
    color_mode: Trace2DColorMode,
    show_next_kill_line: bool,
    zoom: f32,
    static_center: Option<[f32; 2]>,
    selected_kill: Option<KillTraceSegment2D>,
}

/// 计算右下角可拖动靶面微距小窗的最终矩形与夹紧后偏移（消除拖出边界后的死区回程）。
fn compute_pip_rect(
    canvas: Rect,
    target_side: f32,
    header_h: f32,
    offset_from_br: Vec2,
) -> (Rect, Vec2) {
    let max_w = (canvas.width() - 24.0).max(96.0);
    let max_h = (canvas.height() - header_h - 24.0).max(96.0);
    let side = target_side.min(max_w).min(max_h);
    let win_size = Vec2::new(side, side + header_h);

    let default_min = Pos2::new(
        canvas.right() - 12.0 - win_size.x,
        canvas.bottom() - 12.0 - win_size.y,
    );
    let bounds = canvas.shrink(6.0);
    let min_x_lo = bounds.left();
    let min_x_hi = (bounds.right() - win_size.x).max(min_x_lo);
    let min_y_lo = bounds.top();
    let min_y_hi = (bounds.bottom() - win_size.y).max(min_y_lo);

    let raw_min = default_min + offset_from_br;
    let clamped_min = Pos2::new(
        raw_min.x.clamp(min_x_lo, min_x_hi),
        raw_min.y.clamp(min_y_lo, min_y_hi),
    );
    let rect = Rect::from_min_size(clamped_min, win_size);
    let clamped_offset = clamped_min - default_min;
    (rect, clamped_offset)
}

#[inline]
fn kill_class_color(cls: KillTraceClassification) -> Color32 {
    match cls {
        KillTraceClassification::Optimal => palette::GREEN,
        KillTraceClassification::Overshoot => palette::RED,
        KillTraceClassification::Undershoot => palette::AMBER,
        KillTraceClassification::Unknown => palette::TEXT_MUTED,
    }
}

impl ReplayTab {
    /// 渲染 2D 轨迹底部击杀路径分析条（统计过冲/欠冲/最佳 + 可点击击杀胶囊）。
    fn render_trace2d_kill_strip(
        &mut self,
        ui: &mut egui::Ui,
        seq: &ReplaySequence,
        lang: UiLang,
    ) {
        egui::Frame::none()
            .fill(palette::BG_PANEL)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(8.0))
            .inner_margin(Margin::symmetric(10.0, 4.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let mut n_opt = 0usize;
                let mut n_over = 0usize;
                let mut n_under = 0usize;
                let mut eff_sum = 0.0_f32;
                let mut eff_cnt = 0usize;
                for k in &seq.trace_2d_kills {
                    match k.classification {
                        KillTraceClassification::Optimal => n_opt += 1,
                        KillTraceClassification::Overshoot => n_over += 1,
                        KillTraceClassification::Undershoot => n_under += 1,
                        KillTraceClassification::Unknown => {}
                    }
                    if k.classification != KillTraceClassification::Unknown {
                        eff_sum += k.efficiency;
                        eff_cnt += 1;
                    }
                }
                let avg_eff_pct = if eff_cnt > 0 {
                    (eff_sum / eff_cnt as f32) * 100.0
                } else {
                    0.0
                };

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 2.0);
                    ui.label(
                        RichText::new(format!(
                            "● {} {} · ● {} {} · ● {} {} · {} {:.0}%",
                            n_over,
                            tr(lang, "过冲", "Over"),
                            n_under,
                            tr(lang, "欠冲", "Under"),
                            n_opt,
                            tr(lang, "最佳", "Opt"),
                            tr(lang, "效率", "Eff"),
                            avg_eff_pct,
                        ))
                        .size(10.5)
                        .color(palette::TEXT_SECONDARY),
                    );

                    egui::ScrollArea::horizontal()
                        .id_source("replay_2d_kill_chips_scroll")
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(4.0, 2.0);
                                for k in &seq.trace_2d_kills {
                                    let selected = self.trace2d_selected_kill == Some(k.kill_idx);
                                    let dot_col = kill_class_color(k.classification);
                                    let cls_name = match k.classification {
                                        KillTraceClassification::Optimal => {
                                            tr(lang, "最佳瞄准", "Optimal")
                                        }
                                        KillTraceClassification::Overshoot => {
                                            tr(lang, "过度瞄准", "Overshoot")
                                        }
                                        KillTraceClassification::Undershoot => {
                                            tr(lang, "瞄准不足", "Undershoot")
                                        }
                                        KillTraceClassification::Unknown => {
                                            tr(lang, "未知", "Unknown")
                                        }
                                    };
                                    let label = format!("#{}", k.kill_idx);
                                    let resp = ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(label)
                                                    .size(10.0)
                                                    .color(if selected {
                                                        palette::TEXT_PRIMARY
                                                    } else {
                                                        palette::TEXT_SECONDARY
                                                    }),
                                            )
                                            .fill(if selected {
                                                palette::tint(dot_col, 60)
                                            } else {
                                                palette::BG_CARD_ALT
                                            })
                                            .stroke(Stroke::new(
                                                1.0,
                                                if selected { dot_col } else { palette::BORDER },
                                            ))
                                            .rounding(Rounding::same(6.0))
                                            .min_size(Vec2::new(28.0, 20.0)),
                                        )
                                        .on_hover_text(format!(
                                            "#{} {} · {} {:.0}%{}",
                                            k.kill_idx,
                                            cls_name,
                                            tr(lang, "效率", "Eff"),
                                            k.efficiency * 100.0,
                                            if k.overshoot_deg > 0.0 {
                                                format!(" · +{:.1}°", k.overshoot_deg)
                                            } else if k.undershoot_deg > 0.0 {
                                                format!(" · -{:.1}°", k.undershoot_deg)
                                            } else {
                                                String::new()
                                            }
                                        ));

                                    // 在胶囊左侧绘制分类颜色小圆点
                                    let dot_pos = Pos2::new(
                                        resp.rect.left() + 4.5,
                                        resp.rect.top() + 4.5,
                                    );
                                    ui.painter().circle_filled(dot_pos, 2.2, dot_col);

                                    if resp.clicked() {
                                        if selected {
                                            self.trace2d_selected_kill = None;
                                        } else {
                                            self.trace2d_selected_kill = Some(k.kill_idx);
                                            self.playhead_ms = if self.playing {
                                                k.start_ms
                                            } else {
                                                k.end_ms
                                            };
                                            if let Some(pt) = seq.trace_2d.get(k.end_idx) {
                                                if self.trace2d_zoom > 1.05 || !self.trace2d_auto_follow
                                                {
                                                    self.trace2d_center = Some([pt.x, pt.y]);
                                                }
                                            }
                                        }
                                    }
                                }
                            });
                        });
                });
            });
    }
}

/// 绘制 RefleK's 风格 2D 鼠标轨迹回放画布。
#[allow(clippy::too_many_arguments)]
fn paint_refleks_2d_trace(
    painter: &egui::Painter,
    rect: Rect,
    seq: &ReplaySequence,
    frame: &InterpolatedFrame,
    bounds: TraceBounds2D,
    cfg: Trace2DVisualConfig,
    lang: UiLang,
) {
    painter.rect_filled(rect, 0.0, palette::BG_CANVAS);

    if seq.trace_2d.is_empty() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            tr(lang, "当前回放无可用 2D 轨迹数据", "No 2D trace points available"),
            FontId::proportional(13.0),
            palette::TEXT_MUTED,
        );
        return;
    }

    let cur_pt = seq
        .sample_trace_2d_at(frame.t_ms)
        .unwrap_or(seq.trace_2d[0]);
    let center = if cfg.auto_follow {
        [cur_pt.x, cur_pt.y]
    } else {
        cfg.static_center.unwrap_or([bounds.cx, bounds.cy])
    };
    let scale = trace_fit_scale(rect.width(), rect.height(), bounds, cfg.zoom);
    let scr_cx = rect.center().x;
    let scr_cy = rect.center().y;
    let to_pos = |x: f32, y: f32| -> Pos2 {
        Pos2::new(scr_cx + (x - center[0]) * scale, scr_cy + (y - center[1]) * scale)
    };

    // 1. RefleK's 暗色边界盒（Bounding Box）+ 自适应角度网格
    let box_tl = to_pos(bounds.min_x, bounds.min_y);
    let box_br = to_pos(bounds.min_x + bounds.w, bounds.min_y + bounds.h);
    let box_rect = Rect::from_two_pos(box_tl, box_br);
    painter.rect_filled(
        box_rect,
        Rounding::same(4.0),
        palette::tint(Color32::from_rgb(34, 36, 42), 115),
    );
    painter.rect_stroke(
        box_rect,
        Rounding::same(4.0),
        Stroke::new(1.0, palette::tint(Color32::from_rgb(105, 110, 122), 115)),
    );

    let box_clip_rect = box_rect.intersect(rect);
    if box_clip_rect.width() > 4.0 && box_clip_rect.height() > 4.0 {
        let box_clip = painter.with_clip_rect(box_clip_rect);
        let grid_step_deg = [1.0_f32, 2.0, 5.0, 10.0, 30.0]
            .into_iter()
            .find(|&s| s * scale >= 34.0)
            .unwrap_or(30.0);
        let grid_col = palette::tint(Color32::WHITE, 22);
        let mut gx = (bounds.min_x / grid_step_deg).floor() * grid_step_deg;
        while gx <= bounds.min_x + bounds.w {
            let sx = scr_cx + (gx - center[0]) * scale;
            box_clip.line_segment(
                [Pos2::new(sx, box_rect.top()), Pos2::new(sx, box_rect.bottom())],
                Stroke::new(1.0, grid_col),
            );
            gx += grid_step_deg;
        }
        let mut gy = (bounds.min_y / grid_step_deg).floor() * grid_step_deg;
        while gy <= bounds.min_y + bounds.h {
            let sy = scr_cy + (gy - center[1]) * scale;
            box_clip.line_segment(
                [Pos2::new(box_rect.left(), sy), Pos2::new(box_rect.right(), sy)],
                Stroke::new(1.0, grid_col),
            );
            gy += grid_step_deg;
        }
        // 零点微弱十字线
        let origin_p = to_pos(0.0, 0.0);
        let axis_col = palette::tint(Color32::WHITE, 38);
        box_clip.line_segment(
            [
                Pos2::new(box_rect.left(), origin_p.y),
                Pos2::new(box_rect.right(), origin_p.y),
            ],
            Stroke::new(1.0, axis_col),
        );
        box_clip.line_segment(
            [
                Pos2::new(origin_p.x, box_rect.top()),
                Pos2::new(origin_p.x, box_rect.bottom()),
            ],
            Stroke::new(1.0, axis_col),
        );
    }

    // 2. 轨迹线段绘制（RefleK's 蓝→红 / 速度热力 + 步长抽稀与视锥剔除）
    let mut end_idx = seq
        .trace_2d
        .partition_point(|p| p.t_ms <= frame.t_ms)
        .min(seq.trace_2d.len());
    if end_idx == 0 {
        end_idx = 1;
    }
    let tail_ms = match cfg.trail_scope {
        Trace2DTrailScope::Full => f32::INFINITY,
        Trace2DTrailScope::Last2s => 2_000.0,
        Trace2DTrailScope::ShortWindow => cfg.trail_window_ms.max(80.0),
    };
    let tail_start = if tail_ms.is_finite() {
        frame.t_ms - tail_ms
    } else {
        0.0
    };
    let start_idx = if tail_ms.is_finite() {
        seq.trace_2d_index_at(tail_start).min(end_idx.saturating_sub(1))
    } else {
        0
    };

    let count = end_idx.saturating_sub(start_idx);
    let step = if count > 8_000 {
        (count / 8_000).max(1)
    } else {
        1
    };
    let accent_col = palette::accent();
    let end_red = Color32::from_rgb(239, 67, 67);
    let cull_pad = 50.0;

    if count >= 2 {
        let segs = (count / step).max(1) as f32;
        let mut prev = seq.trace_2d[start_idx];
        let mut drawn = 0usize;
        let denom = (frame.t_ms - tail_start).max(1.0);

        let mut i = start_idx + step;
        while i < end_idx {
            let p = seq.trace_2d[i];
            let p1 = to_pos(prev.x, prev.y);
            let p2 = to_pos(p.x, p.y);
            let culled = (p1.x < rect.left() - cull_pad && p2.x < rect.left() - cull_pad)
                || (p1.x > rect.right() + cull_pad && p2.x > rect.right() + cull_pad)
                || (p1.y < rect.top() - cull_pad && p2.y < rect.top() - cull_pad)
                || (p1.y > rect.bottom() + cull_pad && p2.y > rect.bottom() + cull_pad);
            if !culled {
                let (t_frac, alpha, width) = if tail_ms.is_finite() {
                    let age_t = ((p.t_ms - tail_start) / denom).clamp(0.0, 1.0);
                    (age_t, age_t.powf(1.65), 0.8 + 1.3 * age_t)
                } else {
                    let age_ms = (frame.t_ms - p.t_ms).max(0.0);
                    let recency = (-age_ms / 1800.0).exp();
                    (
                        drawn as f32 / segs,
                        (0.03 + 0.92 * recency).clamp(0.03, 0.95),
                        0.8 + 1.2 * recency,
                    )
                };
                if alpha >= 0.015 {
                    let base_col = match cfg.color_mode {
                        Trace2DColorMode::RefleksBlueRed => {
                            lerp_color_rgb(accent_col, end_red, t_frac)
                        }
                        Trace2DColorMode::VelocityHeat => aimlabs_speed_gradient_color(p.speed_deg_s),
                    };
                    let max_a = if tail_ms.is_finite() { 245.0 } else { 255.0 };
                    let stroke_col = palette::tint(base_col, (alpha * max_a).round() as u8);
                    painter.line_segment([p1, p2], Stroke::new(width, stroke_col));
                }
            }
            prev = p;
            drawn += 1;
            i += step;
        }

        // 末尾补连到当前浮点插值点，确保慢放时丝滑无 8ms 阶梯
        let p_prev = to_pos(prev.x, prev.y);
        let p_cur = to_pos(cur_pt.x, cur_pt.y);
        let last_col = match cfg.color_mode {
            Trace2DColorMode::RefleksBlueRed => end_red,
            Trace2DColorMode::VelocityHeat => aimlabs_speed_gradient_color(cur_pt.speed_deg_s),
        };
        painter.line_segment(
            [p_prev, p_cur],
            Stroke::new(
                1.6,
                palette::tint(last_col, 235),
            ),
        );
    }

    // 3. 真实 3D 靶标在 2D 角度平面上的半透明投影圈（对齐 RefleK's 目标投影层）
    let guide_target = seq.resolve_guide_target(frame);
    let next_kill_uid = guide_target.and_then(|(u, _, is_k)| if is_k { Some(u) } else { None });
    if cfg.show_targets {
        for &(uid, pos) in &frame.targets {
            let Some(meta) = seq.target_meta(uid) else {
                continue;
            };
            let (half_w, half_h) = collider_half_extent_cm(meta);
            let Some((tx, ty, ang_rx, ang_ry)) =
                ReplaySequence::project_target_to_trace_2d(frame, cur_pt.x, pos, half_w, half_h)
            else {
                continue;
            };
            let sc = to_pos(tx, ty);
            let rx_px = (ang_rx * scale).max(4.0);
            let ry_px = (ang_ry * scale).max(4.0);
            let is_focus = uid == frame.primary_uid || next_kill_uid == Some(uid);
            let fill = if is_focus {
                palette::tint(Color32::WHITE, 44)
            } else {
                palette::tint(Color32::WHITE, 18)
            };
            let stroke_col = if is_focus {
                palette::tint(Color32::WHITE, 215)
            } else {
                palette::tint(Color32::WHITE, 90)
            };
            match meta.collider_kind {
                replay_collider_kind::CAPSULE => {
                    let r = Rect::from_center_size(sc, Vec2::new(rx_px * 2.0, ry_px * 2.0));
                    painter.rect_filled(r, Rounding::same(rx_px), fill);
                    painter.rect_stroke(r, Rounding::same(rx_px), Stroke::new(1.3, stroke_col));
                }
                replay_collider_kind::BOX => {
                    let r = Rect::from_center_size(sc, Vec2::new(rx_px * 2.0, ry_px * 2.0));
                    painter.rect_filled(r, Rounding::same(2.0), fill);
                    painter.rect_stroke(r, Rounding::same(2.0), Stroke::new(1.3, stroke_col));
                }
                _ => {
                    painter.circle_filled(sc, rx_px, fill);
                    painter.circle_stroke(sc, rx_px, Stroke::new(1.3, stroke_col));
                }
            }
            if next_kill_uid == Some(uid) {
                draw_dashed_circle(
                    painter,
                    sc,
                    rx_px.max(ry_px) + 4.0,
                    Stroke::new(1.2, GUIDE_KILL_LOCK_COLOR.linear_multiply(0.85)),
                    18,
                );
            }
        }
    }

    // 4. 选中击杀段高亮（RefleK's `highlight` 晕光段 + 起点/终点击杀标记）
    if let Some(k) = cfg.selected_kill {
        if k.end_idx > k.start_idx && k.end_idx < seq.trace_2d.len() {
            let h_col = kill_class_color(k.classification);
            let h_stroke = Stroke::new(
                4.5,
                palette::tint(h_col, 105),
            );
            for i in (k.start_idx + 1)..=k.end_idx {
                let p1 = to_pos(seq.trace_2d[i - 1].x, seq.trace_2d[i - 1].y);
                let p2 = to_pos(seq.trace_2d[i].x, seq.trace_2d[i].y);
                painter.line_segment([p1, p2], h_stroke);
            }
            let sp = to_pos(seq.trace_2d[k.start_idx].x, seq.trace_2d[k.start_idx].y);
            let ep = to_pos(seq.trace_2d[k.end_idx].x, seq.trace_2d[k.end_idx].y);
            painter.circle_filled(sp, 3.5, h_col);
            painter.circle_filled(ep, 5.5, h_col);
            painter.circle_stroke(
                ep,
                5.5,
                Stroke::new(1.5, palette::tint(Color32::WHITE, 200)),
            );
        }
    }

    // 5. 准心 → 下一击杀目标引导虚线
    let cur_screen = to_pos(cur_pt.x, cur_pt.y);
    if cfg.show_next_kill_line {
        if let Some((uid, pos, is_next_kill)) = guide_target {
            let (hw, hh) = seq
                .target_meta(uid)
                .map(collider_half_extent_cm)
                .unwrap_or((30.0, 30.0));
            if let Some((tx, ty, _, _)) =
                ReplaySequence::project_target_to_trace_2d(frame, cur_pt.x, pos, hw, hh)
            {
                let tp = to_pos(tx, ty);
                if (tp - cur_screen).length() > 5.0 {
                    let col = if is_next_kill {
                        GUIDE_KILL_LOCK_COLOR
                    } else {
                        GUIDE_LINE_COLOR
                    };
                    draw_dashed_line(
                        painter,
                        cur_screen,
                        tp,
                        Stroke::new(1.3, col.linear_multiply(0.8)),
                        6.0,
                        4.0,
                    );
                }
            }
        }
    }

    // 6. 起点蓝点 & 离散战斗事件标记（Miss/Kill 全量，Hit 超过 250 个自动抽稀）
    if cfg.trail_scope == Trace2DTrailScope::Full && count >= 2 {
        let fp = to_pos(seq.trace_2d[start_idx].x, seq.trace_2d[start_idx].y);
        painter.circle_filled(fp, 2.5, accent_col);
    }

    if cfg.click_mode != Trace2DClickMode::None {
        let denom = (frame.t_ms - tail_start).max(1.0);
        let hit_total = seq
            .trace_2d_events
            .iter()
            .filter(|e| e.event_kind == KIND_HIT && e.t_ms >= tail_start && e.t_ms <= frame.t_ms)
            .count();
        let hit_stride = (hit_total / 250).max(1);
        let mut hit_seen = 0usize;

        for e in &seq.trace_2d_events {
            if e.t_ms > frame.t_ms || e.t_ms < tail_start {
                continue;
            }
            if cfg.click_mode == Trace2DClickMode::KillsAndMisses && e.event_kind == KIND_HIT {
                continue;
            }
            let ev_alpha = if tail_ms.is_finite() {
                ((e.t_ms - tail_start) / denom).clamp(0.0, 1.0).powf(1.2)
            } else {
                0.12 + 0.88 * (-(frame.t_ms - e.t_ms).max(0.0) / 2500.0).exp()
            };
            if ev_alpha < 0.05 {
                continue;
            }
            let ep = to_pos(e.x, e.y);
            if !rect.expand(12.0).contains(ep) {
                continue;
            }
            let a_u8 = (ev_alpha * 235.0).round() as u8;
            match e.event_kind {
                KIND_KILL => {
                    painter.circle_filled(ep, 3.8, palette::tint(EVENT_KILL, a_u8));
                    painter.circle_stroke(
                        ep,
                        3.8,
                        Stroke::new(1.2, palette::tint(Color32::WHITE, a_u8)),
                    );
                }
                KIND_MISS => {
                    painter.circle_stroke(ep, 2.8, Stroke::new(1.4, palette::tint(EVENT_MISS, a_u8)));
                }
                _ => {
                    hit_seen += 1;
                    if hit_seen.is_multiple_of(hit_stride) {
                        painter.circle_filled(
                            ep,
                            2.2,
                            palette::tint(Color32::from_rgb(248, 250, 252), a_u8),
                        );
                        painter.circle_stroke(
                            ep,
                            2.2,
                            Stroke::new(0.8, palette::tint(Color32::from_rgb(15, 23, 42), a_u8)),
                        );
                    }
                }
            }
        }
    }

    // 当前游标红点
    painter.circle_filled(cur_screen, 3.2, end_red);
    painter.circle_stroke(
        cur_screen,
        3.2,
        Stroke::new(1.3, palette::tint(Color32::WHITE, 225)),
    );

    // 7. 左上角精简 HUD
    painter.text(
        Pos2::new(rect.left() + 12.0, rect.top() + 10.0),
        Align2::LEFT_TOP,
        format!(
            "{} · {:.0}°/s · {} · {}",
            tr(lang, "2D 轨迹", "2D Trace"),
            cur_pt.speed_deg_s,
            if cfg.auto_follow {
                tr(lang, "跟随", "Follow")
            } else {
                tr(lang, "静态", "Static")
            },
            tr(lang, "滚轮缩放 / 拖拽平移", "Scroll Zoom / Drag Pan")
        ),
        FontId::proportional(10.5),
        palette::TEXT_SECONDARY,
    );
}

/// 在 2D 轨迹画布右下角绘制可拖动「靶面微距」悬浮小窗（PiP）。
#[allow(clippy::too_many_arguments)]
fn paint_pip_target_micro_window(
    painter: &egui::Painter,
    pip_rect: Rect,
    header_rect: Rect,
    size_btn_rect: Rect,
    close_btn_rect: Rect,
    seq: &ReplaySequence,
    frame: &InterpolatedFrame,
    trail_ms: f32,
    vis_cfg: FpvVisualConfig,
    expanded: bool,
    highlight_border: bool,
    lang: UiLang,
) {
    // 柔阴影
    let shadow_rect = pip_rect.translate(Vec2::new(0.0, 4.0)).expand(2.0);
    painter.rect_filled(
        shadow_rect,
        Rounding::same(12.0),
        Color32::from_rgba_unmultiplied(0, 0, 0, 110),
    );

    // 外壳容器
    painter.rect_filled(pip_rect, Rounding::same(10.0), palette::BG_PANEL);

    // 顶部拖拽标题栏
    let hdr_clip = painter.with_clip_rect(header_rect);
    hdr_clip.rect_filled(
        header_rect,
        Rounding {
            nw: 10.0,
            ne: 10.0,
            sw: 0.0,
            se: 0.0,
        },
        palette::BG_CARD_ALT,
    );
    hdr_clip.text(
        Pos2::new(header_rect.left() + 8.0, header_rect.center().y),
        Align2::LEFT_CENTER,
        format!("⋮⋮ {}", tr(lang, "靶面微距", "Target Micro")),
        FontId::proportional(10.5),
        palette::TEXT_PRIMARY,
    );

    // 尺寸切换按钮（⤢ / ⤡）与最小化按钮（—）
    hdr_clip.rect_filled(size_btn_rect, Rounding::same(5.0), palette::BG_RAISED);
    hdr_clip.text(
        size_btn_rect.center(),
        Align2::CENTER_CENTER,
        if expanded { "⤡" } else { "⤢" },
        FontId::proportional(10.5),
        palette::TEXT_PRIMARY,
    );
    hdr_clip.rect_filled(close_btn_rect, Rounding::same(5.0), palette::BG_RAISED);
    hdr_clip.text(
        close_btn_rect.center(),
        Align2::CENTER_CENTER,
        "—",
        FontId::proportional(10.0),
        palette::TEXT_SECONDARY,
    );

    // 底部微距画布裁切渲染
    let body_rect = Rect::from_min_max(
        Pos2::new(pip_rect.left() + 1.0, header_rect.bottom()),
        Pos2::new(pip_rect.right() - 1.0, pip_rect.bottom() - 1.0),
    );
    if body_rect.width() > 16.0 && body_rect.height() > 16.0 {
        let body_clip = painter.with_clip_rect(body_rect);
        paint_target_plane(&body_clip, body_rect, seq, frame, trail_ms, vis_cfg, lang, true);
    }

    let border_col = if highlight_border {
        palette::accent()
    } else {
        palette::BORDER_STRONG
    };
    painter.rect_stroke(
        pip_rect,
        Rounding::same(10.0),
        Stroke::new(if highlight_border { 1.4 } else { 1.0 }, border_col),
    );
}

// ============================================================================
// 靶面微距视口（嵌入 2D 轨迹右下角悬浮小窗，保留完整 1R/2R/3R 与 Aimlabs 渐变）
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn paint_target_plane(
    painter: &egui::Painter,
    rect: Rect,
    seq: &ReplaySequence,
    frame: &InterpolatedFrame,
    trail_ms: f32,
    vis_cfg: FpvVisualConfig,
    lang: UiLang,
    compact: bool,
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
            FontId::proportional(if compact { 10.5 } else { 13.0 }),
            palette::TEXT_MUTED,
        );
        return;
    };

    let (half_w, half_h) = collider_half_extent_cm(meta);
    let scale = (rect.width().min(rect.height()) * 0.84) / (6.0 * half_w.max(1.0));
    let r_px = half_w * scale;
    let h_px = half_h * scale;

    for k in 1..=3 {
        draw_dashed_circle(
            painter,
            center,
            r_px * k as f32,
            Stroke::new(1.0, palette::tint(Color32::from_rgb(45, 212, 191), 40)),
            28,
        );
    }
    draw_dashed_line(
        painter,
        Pos2::new(rect.left(), center.y),
        Pos2::new(rect.right(), center.y),
        Stroke::new(1.0, palette::tint(Color32::from_rgb(56, 189, 248), 34)),
        6.0,
        6.0,
    );
    draw_dashed_line(
        painter,
        Pos2::new(center.x, rect.top()),
        Pos2::new(center.x, rect.bottom()),
        Stroke::new(1.0, palette::tint(Color32::from_rgb(56, 189, 248), 34)),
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
            let hud_text = if compact {
                format!("{:.1}m · {:+.1},{:+.1}cm", dist, off.x, off.y)
            } else {
                format!(
                    "{}  {:.2} m   du {:+.1} cm  dv {:+.1} cm",
                    collider_label(meta.collider_kind, lang),
                    dist,
                    off.x,
                    off.y
                )
            };
            painter.text(
                Pos2::new(
                    rect.left() + if compact { 8.0 } else { 12.0 },
                    rect.top() + if compact { 6.0 } else { 10.0 },
                ),
                Align2::LEFT_TOP,
                hud_text,
                FontId::proportional(if compact { 9.5 } else { 11.0 }),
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
            if compact { 0.85 } else { 1.1 },
            lang,
        );
    }

    painter.text(
        Pos2::new(
            rect.right() - if compact { 7.0 } else { 12.0 },
            rect.bottom() - if compact { 6.0 } else { 18.0 },
        ),
        Align2::RIGHT_BOTTOM,
        if compact {
            "6R"
        } else {
            tr(lang, "视野 6R（每环 1R）", "FOV 6R (1R per ring)")
        },
        FontId::proportional(if compact { 9.0 } else { 10.0 }),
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
            palette::tint(Color32::from_rgb(20, 96, 92), 155),
        );

        if !seq.performance.segments.is_empty() && !seq.performance.is_beam {
            let mid_y = track.center().y;
            painter.line_segment(
                [Pos2::new(track.left(), mid_y), Pos2::new(track.right(), mid_y)],
                Stroke::new(0.8, palette::tint(Color32::from_rgb(148, 163, 184), 55)),
            );
        }

        for seg in &seq.performance.segments {
            for pair in seg.windows(2) {
                let point = |s: crate::gui::replay_math::PerfSample| {
                    Pos2::new(
                        track.left() + (s.t_ms / dur_ms).clamp(0.0, 1.0) * track.width(),
                        track.bottom() - s.norm_y.clamp(0.0, 1.0) * track.height(),
                    )
                };
                let a = point(pair[0]);
                let b = point(pair[1]);
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        Pos2::new(a.x, track.bottom()),
                        a,
                        b,
                        Pos2::new(b.x, track.bottom()),
                    ],
                    palette::tint(palette::accent(), 72),
                    Stroke::NONE,
                ));
                painter.line_segment(
                    [a, b],
                    Stroke::new(1.8, palette::tint(palette::accent(), 210)),
                );
            }
        }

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
                let is_major = s.is_multiple_of(major_step_s);
                if is_major {
                    painter.line_segment(
                        [
                            Pos2::new(x, track.bottom()),
                            Pos2::new(x, track.bottom() + 5.0),
                        ],
                        Stroke::new(1.1, palette::tint(Color32::from_rgb(148, 163, 184), 150)),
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
                } else if s.is_multiple_of(minor_step_s) {
                    painter.line_segment(
                        [
                            Pos2::new(x, track.bottom()),
                            Pos2::new(x, track.bottom() + 3.0),
                        ],
                        Stroke::new(0.8, palette::tint(Color32::from_rgb(100, 116, 139), 95)),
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
                    Stroke::new(1.2, palette::tint(Color32::from_rgb(241, 245, 249), 170)),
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
    let stroke = Stroke::new(1.4, palette::tint(Color32::from_rgb(226, 232, 240), 210));
    for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
        painter.line_segment(
            [
                Pos2::new(c.x + dx * gap, c.y + dy * gap),
                Pos2::new(c.x + dx * (gap + arm), c.y + dy * (gap + arm)),
            ],
            stroke,
        );
    }
    painter.circle_filled(c, 1.6, palette::tint(Color32::from_rgb(226, 232, 240), 230));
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
        palette::tint(c, (255.0 * alpha.clamp(0.0, 1.0)).round() as u8)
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
            let bg = painter.add(egui::Shape::Noop);
            let bounds = painter.text(
                Pos2::new(p.x, p.y - r - 2.0),
                Align2::CENTER_BOTTOM,
                tr(lang, "击杀", "Kill"),
                FontId::proportional(9.0),
                a(EVENT_KILL),
            );
            painter.set(bg, label_backdrop(bounds, alpha));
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

    #[test]
    fn test_replay_timeline_controls_never_overlap_at_max_font_narrow_width() {
        let mut seq = ReplaySequence::build(&sample_replay(triple_frames()));
        seq.performance = crate::gui::replay_math::ReplayPerformance::build(&seq, false);
        assert!(!seq.performance.segments.is_empty());
        let report = AiCoachSessionReport::default();

        for (width, scale) in [(397.0, 1.50), (320.0, 1.50), (320.0, 1.0), (800.0, 1.0)] {
            for lang in [UiLang::Zh, UiLang::En] {
                let texts = crate::gui::history_shell::tests::visible_texts(width, scale, |ui| {
                    let mut tab = ReplayTab::new();
                    // 按窗口高度布局画布，保留足够的裁剪高度以检查滚动区底部。
                    tab.set_viewport_height_hint(Some(560.0));
                    let mut state = TabSharedContext {
                        selected_shot_id: &mut None,
                        requested_replay_shot: &mut None,
                        requested_tab: &mut None,
                        requested_session_path: &mut None,
                        current_session_path: None,
                        all_sessions: &[],
                        lang,
                        is_simple_mode: false,
                        insights: None,
                        requested_rating_page: &mut false,
                        requested_shot_jump: &mut None,
                        is_aggregated_view: false,
                        aggregated_run_count: 1,
                        replay: Some(&seq),
                        replay_error: None,
                        compare_report: None,
                        compare_replay: None,
                    };
                    tab.ui(ui, &report, &mut state);
                });
                for (text, rect, _) in &texts {
                    assert!(
                        rect.right() <= width + 2.0,
                        "{width} / {lang:?}：{text} {rect:?}"
                    );
                }
                let legend = tr(lang, "表现曲线", "Perf curve");
                let legends: Vec<_> = texts.iter().filter(|(s, _, _)| s == legend).collect();
                assert_eq!(legends.len(), 1, "{texts:?}");
                assert_eq!(legends[0].2, 1, "图例被拆行：{texts:?}");
                let hint = tr(lang, "Space 播放/暂停", "Space Play/Pause");
                let hint_rect = texts
                    .iter()
                    .find(|(s, _, _)| s.starts_with(hint))
                    .unwrap_or_else(|| panic!("缺少快捷键提示：{texts:?}"))
                    .1;
                // 顶部也有播放按钮，只检查时间轴时钟之后的控件。
                let clock = texts
                    .iter()
                    .rposition(|(s, _, _)| s.starts_with("Tick "))
                    .unwrap_or_else(|| panic!("缺少时间轴时钟：{texts:?}"));
                for label in [
                    tr(lang, "◀ 上一空枪", "◀ Prev Miss"),
                    tr(lang, "▶ 播放", "▶ Play"),
                    tr(lang, "下一空枪 ▶", "Next Miss ▶"),
                    tr(lang, "◀ 上次击杀", "◀ Prev Kill"),
                    tr(lang, "下次击杀 ▶", "Next Kill ▶"),
                    tr(lang, "命中 ", "Hit "),
                    legend,
                ] {
                    let rect = texts[clock + 1..]
                        .iter()
                        .find(|(s, _, _)| s.starts_with(label))
                        .unwrap_or_else(|| panic!("时间轴缺少 {label}：{texts:?}"))
                        .1;
                    assert!(
                        !hint_rect.intersects(rect),
                        "{width} / {lang:?}：{label} {rect:?} 与 {hint_rect:?} 重叠"
                    );
                }
            }
        }
    }

    fn sample_replay(frames: Vec<ReplayFrameTuple>) -> SessionReplayData {
        SessionReplayData {
            source_start_ms: None,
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
    fn retained_window_slow_motion_uses_the_report_shot_id() {
        let mut seq = ReplaySequence::build(&sample_replay(triple_frames()));
        seq.duration_ms = 10000;
        seq.is_truncated_window = true;
        seq.source_start_ms = Some(20000);
        let mut report = AiCoachSessionReport::default();
        for (id, t) in [(3, 12000.0), (14, 22000.0)] {
            report.shot_events.push(crate::types::ShotEventRecord {
                shot_id: id,
                t_ms: t,
                ..Default::default()
            });
        }
        assert_eq!(seq.shot_time_ms(3, &report), None);
        let mut tab = ReplayTab::new();
        tab.jump_to_shot_slowmo(14, &report, &seq);
        assert_eq!(tab.playhead_ms, 1400.0);
        assert_eq!(tab.speed_idx, 0);
        assert!(tab.playing);
    }

    #[test]
    fn rolling_windows_separate_click_performance_and_target_dwell() {
        use crate::gui::replay_math::ReplayPerformance;
        let mut seq = ReplaySequence::build(&sample_replay(triple_frames()));
        seq.duration_ms = 10000;
        let mut f = seq.frames[0].clone();
        f.yaw_deg = 0.0;
        f.pitch_deg = 0.0;
        seq.frames = (0..=20)
            .map(|i| {
                let mut f = f.clone();
                f.t_ms = i as f32 * 500.0;
                if i >= 10 {
                    f.yaw_deg = 90.0;
                }
                f
            })
            .collect();
        seq.events = (0..20)
            .map(|i| {
                let mut e = seq.events[0];
                e.t_offset_ms = i * 500;
                e.event_kind = if i < 10 { KIND_HIT } else { KIND_MISS };
                e
            })
            .collect();
        for beam in [false, true] {
            let curve = ReplayPerformance::build(&seq, beam);
            assert_eq!(curve.is_beam, beam);
            assert_eq!(curve.peak, Some(0.0));
            assert_eq!(curve.low, Some(5000.0));
            assert_eq!(curve.segments.len(), 1);
            assert_eq!(curve.samples.first().unwrap().0, 0.0);
            assert_eq!(curve.samples.last().unwrap().0, 10000.0);
            if beam {
                assert_eq!(curve.samples.first().unwrap().1, 1.0);
                assert_eq!(curve.samples.last().unwrap().1, 0.0);
                assert!((curve.value_at_ms(500.0).unwrap() - 1.0).abs() < 1e-3);
            } else {
                assert!(curve.samples.first().unwrap().1 > 0.5);
                assert!(curve.samples.last().unwrap().1 < 0.5);
                assert!(curve.value_at_ms(500.0).unwrap() > 0.0);
                assert!(curve.value_at_ms(9500.0).unwrap() < 0.0);
            }
        }
    }

    #[test]
    fn perf_curve_handles_edge_cases_short_runs_and_gaps() {
        use crate::gui::replay_math::ReplayPerformance;
        let mut base = ReplaySequence::build(&sample_replay(triple_frames()));
        let f0 = base.frames[0].clone();
        let ev0 = base.events[0];

        // 1. 全零事件点击局：恒居中线 0.5，且覆盖到非 250ms 整倍数的末尾端点
        base.duration_ms = 6100;
        base.frames = (0..=12)
            .map(|i| {
                let mut f = f0.clone();
                f.t_ms = (i as f32 * 500.0).min(6100.0);
                f
            })
            .collect();
        base.frames.last_mut().unwrap().t_ms = 6100.0;
        base.events.clear();
        let zero_click = ReplayPerformance::build(&base, false);
        assert_eq!(zero_click.peak, None);
        assert_eq!(zero_click.low, None);
        assert_eq!(zero_click.samples.last().unwrap().0, 6100.0);
        assert!(zero_click.samples.iter().all(|&(_, y)| (y - 0.5).abs() < 1e-5));

        // 2. 全程正收益点击局：最低点也应 >= 0.5（零速率固定中线）
        base.events = (0..=12)
            .map(|i| {
                let mut e = ev0;
                e.t_offset_ms = (i * 500).min(6100);
                e.event_kind = KIND_HIT;
                e
            })
            .collect();
        base.events.truncate(13);
        let pos_click = ReplayPerformance::build(&base, false);
        assert!(pos_click.samples.iter().all(|&(_, y)| y >= 0.5 - 1e-5));

        // 3. 帧间隔 > 1000ms 时应切分为两段，不跨空档连线
        base.duration_ms = 8000;
        base.frames = vec![
            {
                let mut f = f0.clone();
                f.t_ms = 0.0;
                f
            },
            {
                let mut f = f0.clone();
                f.t_ms = 500.0;
                f
            },
            {
                let mut f = f0.clone();
                f.t_ms = 1000.0;
                f
            },
            {
                let mut f = f0.clone();
                f.t_ms = 5000.0;
                f
            },
            {
                let mut f = f0.clone();
                f.t_ms = 5500.0;
                f
            },
            {
                let mut f = f0.clone();
                f.t_ms = 6000.0;
                f
            },
        ];
        let gapped = ReplayPerformance::build(&base, true);
        assert_eq!(gapped.segments.len(), 2);
        assert!(gapped.value_at_ms(3000.0).is_none());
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
        tab.mode = ReplayViewMode::Trace2D;
        tab.sync_session(seq.duration_ms as f32, Some(path));
        assert_eq!(tab.playhead_ms, 4.0);

        tab.sync_session(
            seq.duration_ms as f32,
            Some(std::path::Path::new("other.json")),
        );
        assert_eq!(tab.playhead_ms, 0.0);
    }

    #[test]
    fn test_pip_rect_defaults_to_bottom_right_and_clamps_drag() {
        let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0));
        let header_h = 24.0;
        let side = 216.0;

        // 默认停靠右下角内缩 12px
        let (r0, off0) = compute_pip_rect(canvas, side, header_h, Vec2::ZERO);
        assert_eq!(off0, Vec2::ZERO);
        assert!((r0.right() - (1000.0 - 12.0)).abs() < 1e-3);
        assert!((r0.bottom() - (600.0 - 12.0)).abs() < 1e-3);
        assert!((r0.width() - side).abs() < 1e-3);
        assert!((r0.height() - (side + header_h)).abs() < 1e-3);

        // 拖出左上角外侧时必须夹紧在 canvas.shrink(6.0) 内，且返回夹紧后的等效偏移
        let (r_tl, off_tl) = compute_pip_rect(canvas, side, header_h, Vec2::new(-5000.0, -5000.0));
        assert!((r_tl.left() - 6.0).abs() < 1e-3);
        assert!((r_tl.top() - 6.0).abs() < 1e-3);
        let (r_tl2, _) = compute_pip_rect(canvas, side, header_h, off_tl);
        assert_eq!(r_tl, r_tl2);

        // 拖出右下角外侧时同样夹紧在 canvas.shrink(6.0) 内
        let (r_br, _) = compute_pip_rect(canvas, side, header_h, Vec2::new(5000.0, 5000.0));
        assert!((r_br.right() - (1000.0 - 6.0)).abs() < 1e-3);
        assert!((r_br.bottom() - (600.0 - 6.0)).abs() < 1e-3);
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

        for (mode, pip_vis) in [
            (ReplayViewMode::Fpv, true),
            (ReplayViewMode::Trace2D, true),
            (ReplayViewMode::Trace2D, false),
        ] {
            tab.mode = mode;
            tab.pip_visible = pip_vis;
            tab.playhead_ms = 6.0;
            let mut ctx_state = TabSharedContext {
                requested_replay_shot: &mut None,
                selected_shot_id: &mut shot,
                requested_tab: &mut req_tab,
                requested_session_path: &mut req_session,
                current_session_path: None,
                all_sessions: &sessions,
                lang: UiLang::Zh,
                is_simple_mode: false,
                insights: None,
                requested_rating_page: &mut false,
                requested_shot_jump: &mut None,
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
                "{mode:?} (pip={pip_vis}) 模式无绘制图元，回放面板可能未渲染"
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

        for mode in [ReplayViewMode::Fpv, ReplayViewMode::Trace2D] {
            tab.mode = mode;
            tab.sync_session(seq_cur.duration_ms.max(seq_cmp.duration_ms) as f32, Some(cur_path));
            // 超过当前局 (16ms) 但仍在对比局 (32ms) 内：不得被截断到 16ms
            tab.playhead_ms = 24.0;
            let mut ctx_state = TabSharedContext {
                requested_replay_shot: &mut None,
                selected_shot_id: &mut shot,
                requested_tab: &mut req_tab,
                requested_session_path: &mut req_session,
                current_session_path: Some(cur_path),
                all_sessions: &sessions,
                lang: UiLang::Zh,
                is_simple_mode: false,
                insights: None,
                requested_rating_page: &mut false,
                requested_shot_jump: &mut None,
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

    #[test]
    fn test_replay_panel_shows_problem_shot_slowmo_strip() {
        let mut raw = sample_replay(triple_frames());
        raw.duration_ms = 24000;
        let seq = ReplaySequence::build(&raw);
        let mut report = AiCoachSessionReport::default();
        report.shot_events.push(crate::types::ShotEventRecord {
            shot_id: 7,
            t_ms: 8500.0,
            is_hit: false,
            ..Default::default()
        });
        let mut ins = crate::gui::local_insights::compute_local_session_insights(
            &report,
            None,
            "relaxed_claw",
            UiLang::Zh,
        );
        ins.issues = vec![crate::gui::local_insights::CoachIssue {
            title: "早按抢射偏高".into(),
            severity: "high",
            metric: "60%".into(),
            detail: "测试问题枪提示".into(),
            example_shots: vec![7],
            focus_axis: crate::gui::local_insights::FocusYAxisHint::RadialError,
        }];

        for (lang, width) in [(UiLang::Zh, 1280.0), (UiLang::En, 980.0)] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let mut tab = ReplayTab::new();
            let mut shot = None;
            let mut req_tab = None;
            let mut req_session = None;
            let cur_path = std::path::Path::new("problem_shot.json");
            let mut ctx_state = TabSharedContext {
                requested_replay_shot: &mut None,
                selected_shot_id: &mut shot,
                requested_tab: &mut req_tab,
                requested_session_path: &mut req_session,
                current_session_path: Some(cur_path),
                all_sessions: &[],
                lang,
                is_simple_mode: false,
                insights: Some(&ins),
                requested_rating_page: &mut false,
                requested_shot_jump: &mut None,
                is_aggregated_view: false,
                aggregated_run_count: 1,
                replay: Some(&seq),
                replay_error: None,
                compare_report: None,
                compare_replay: None,
            };
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 800.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let viewport = ui.max_rect();
                        tab.ui(ui, &report, &mut ctx_state);
                        assert!(
                            ui.min_rect().right() <= viewport.right() + 4.0,
                            "replay problem shots strip overflowed at width={width}"
                        );
                    });
                },
            );
            assert!(!out.shapes.is_empty());
        }
    }

    #[test]
    fn test_fit_fpv_viewport_aspect_centers_16_9_on_ultrawide_and_preserves_normal_canvas() {
        let normal = Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 540.0));
        assert_eq!(fit_fpv_viewport_aspect(normal), normal);

        let flattened = Rect::from_min_size(Pos2::new(100.0, 200.0), Vec2::new(900.0, 180.0));
        let fitted = fit_fpv_viewport_aspect(flattened);
        assert!((fitted.width() - 320.0).abs() < 0.01);
        assert!((fitted.height() - 180.0).abs() < 0.01);
        assert!((fitted.center().x - flattened.center().x).abs() < 0.01);
    }

    #[test]
    fn test_fpv_drag_hit_test_rejects_letterbox_header_and_divider() {
        // 单栏超宽：左右留边不属于有效 3D 视口
        let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 400.0));
        let fitted = fit_fpv_viewport_aspect(canvas);
        assert!(fitted.width() < canvas.width());
        assert!(!fpv_view_contains(
            Pos2::new(20.0, 200.0),
            false,
            fitted,
            Rect::NOTHING,
            Rect::NOTHING
        ));
        assert!(fpv_view_contains(
            Pos2::new(450.0, 200.0),
            false,
            fitted,
            Rect::NOTHING,
            Rect::NOTHING
        ));

        // 双栏：标题行与中间分隔线都不允许作为拖拽起点
        let left = Rect::from_min_max(Pos2::new(0.0, 26.0), Pos2::new(446.0, 400.0));
        let right = Rect::from_min_max(Pos2::new(452.0, 26.0), Pos2::new(898.0, 400.0));
        assert!(!fpv_view_contains(
            Pos2::new(449.0, 200.0),
            true,
            canvas,
            left,
            right
        ));
        assert!(!fpv_view_contains(
            Pos2::new(200.0, 10.0),
            true,
            canvas,
            left,
            right
        ));
        assert!(fpv_view_contains(
            Pos2::new(200.0, 200.0),
            true,
            canvas,
            left,
            right
        ));
        assert!(fpv_view_contains(
            Pos2::new(700.0, 200.0),
            true,
            canvas,
            left,
            right
        ));
    }

    #[test]
    fn test_replay_tab_inside_scrolled_area_does_not_panic_or_leak_panels() {
        let ctx = egui::Context::default();
        let raw = sample_replay(triple_frames());
        let seq = ReplaySequence::build(&raw);
        let report = AiCoachSessionReport::default();
        let mut tab = ReplayTab::new();
        let mut selected_shot_id = None;
        let mut requested_replay_shot = None;
        let mut requested_tab = None;
        let mut requested_session_path = None;
        let mut ctx_state = TabSharedContext {
            selected_shot_id: &mut selected_shot_id,
            requested_replay_shot: &mut requested_replay_shot,
            requested_tab: &mut requested_tab,
            requested_session_path: &mut requested_session_path,
            current_session_path: None,
            all_sessions: &[],
            lang: UiLang::Zh,
            is_simple_mode: false,
            insights: None,
            requested_rating_page: &mut false,
            requested_shot_jump: &mut None,
            is_aggregated_view: false,
            aggregated_run_count: 1,
            replay: Some(&seq),
            replay_error: None,
            compare_report: None,
            compare_replay: None,
        };
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 420.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::hover());
                    tab.set_viewport_height_hint(Some(ui.available_height()));
                    egui::ScrollArea::vertical()
                        .id_source("test_replay_scroll_clip")
                        .vertical_scroll_offset(120.0)
                        .show(ui, |ui| {
                            tab.ui(ui, &report, &mut ctx_state);
                        });
                });
            },
        );
        assert!(!out.shapes.is_empty());
    }

    #[test]
    fn test_target_color_sync_custom_and_legacy_settings_compat() {
        let legacy: crate::gui::settings::AppSettings =
            serde_json::from_str("{}").expect("空 JSON 应兼容反序列化");
        assert!(legacy.replay_custom_target_rgb.is_none());

        let mut tab = ReplayTab::new();
        tab.kovaaks_palette.target_rgb = Some([48, 48, 48]);
        tab.bg_source = BgColorSource::KovaaksSync;
        assert_eq!(tab.visual_config().target_override_rgb, Some([48, 48, 48]));

        tab.bg_source = BgColorSource::CustomColor;
        tab.custom_target_rgb = [12, 200, 140];
        assert_eq!(tab.visual_config().target_override_rgb, Some([12, 200, 140]));

        let mut settings = crate::gui::settings::AppSettings::default();
        assert!(tab.sync_to_settings(&mut settings));
        assert_eq!(settings.replay_custom_target_rgb, Some([12, 200, 140]));

        let mut tab2 = ReplayTab::new();
        tab2.apply_settings(&settings, None);
        assert_eq!(tab2.custom_target_rgb, [12, 200, 140]);
    }

    #[test]
    fn test_free_look_resets_across_all_play_and_session_switches() {
        let seq = ReplaySequence::build(&sample_replay(triple_frames()));
        let mut report = AiCoachSessionReport::default();
        report.shot_events.push(crate::types::ShotEventRecord {
            shot_id: 1,
            t_ms: 8.0,
            ..Default::default()
        });
        let mut tab = ReplayTab::new();

        tab.fpv_look_yaw_off = 25.0;
        tab.fpv_look_pitch_off = -12.0;
        tab.toggle_play(seq.duration_ms as f32);
        assert!(tab.playing);
        assert_eq!(tab.fpv_look_yaw_off, 0.0);
        assert_eq!(tab.fpv_look_pitch_off, 0.0);

        tab.playing = false;
        tab.fpv_look_yaw_off = 18.0;
        tab.fpv_look_pitch_off = 9.0;
        tab.jump_to_event(&seq, KIND_MISS, true, 350.0, true);
        assert_eq!(tab.fpv_look_yaw_off, 0.0);
        assert_eq!(tab.fpv_look_pitch_off, 0.0);

        tab.playing = false;
        tab.fpv_look_yaw_off = -33.0;
        tab.jump_to_shot_slowmo(1, &report, &seq);
        assert!(tab.playing);
        assert_eq!(tab.fpv_look_yaw_off, 0.0);

        tab.playing = false;
        tab.fpv_look_yaw_off = 44.0;
        tab.sync_session(
            seq.duration_ms as f32,
            Some(std::path::Path::new("run_a.json")),
        );
        assert_eq!(tab.fpv_look_yaw_off, 0.0);

        // 方向键逐帧：暂停并复位
        tab.playing = true;
        tab.fpv_look_yaw_off = 12.0;
        tab.fpv_look_pitch_off = -6.0;
        tab.step_playhead(seq.base_interval_ms.max(1) as f32, seq.duration_ms as f32);
        assert!(!tab.playing);
        assert_eq!(tab.fpv_look_yaw_off, 0.0);
        assert_eq!(tab.fpv_look_pitch_off, 0.0);

        // 双局同播开关切换：复位
        tab.fpv_look_yaw_off = 25.0;
        tab.fpv_look_pitch_off = 10.0;
        tab.toggle_compare_sync();
        assert!(tab.compare_sync_enabled);
        assert_eq!(tab.fpv_look_yaw_off, 0.0);
        assert_eq!(tab.fpv_look_pitch_off, 0.0);

        // 对比局变更：复位；同一对比局重复渲染不得反复清零
        let cmp_a = ReplaySequence::build(&sample_replay(triple_frames()));
        let cmp_b = ReplaySequence::build(&sample_replay(triple_frames()));
        tab.sync_compare_session(Some(&cmp_a));
        tab.fpv_look_yaw_off = 18.0;
        tab.sync_compare_session(Some(&cmp_a));
        assert_eq!(tab.fpv_look_yaw_off, 18.0);
        tab.sync_compare_session(Some(&cmp_b));
        assert_eq!(tab.fpv_look_yaw_off, 0.0);

        // 生产路径：`compare_replay` 是结构体内联字段，切换对比基准时同一内存槽位被原地覆写；
        // 必须依赖 `sequence_id` 而不是指针地址，否则地址不变会漏复位。
        let mut compare_slot = Some(ReplaySequence::build(&sample_replay(triple_frames())));
        tab.sync_compare_session(compare_slot.as_ref());
        tab.fpv_look_yaw_off = 21.0;
        tab.fpv_look_pitch_off = -7.0;
        let old_id = compare_slot.as_ref().unwrap().sequence_id;
        let old_addr = compare_slot.as_ref().unwrap() as *const ReplaySequence as usize;
        compare_slot = Some(ReplaySequence::build(&sample_replay(triple_frames())));
        let new_seq = compare_slot.as_ref().unwrap();
        assert_eq!(
            new_seq as *const ReplaySequence as usize, old_addr,
            "测试必须模拟同一 Option 槽位原地覆写"
        );
        assert_ne!(new_seq.sequence_id, old_id, "新回放序列必须分配新身份");
        tab.sync_compare_session(compare_slot.as_ref());
        assert_eq!(tab.fpv_look_yaw_off, 0.0);
        assert_eq!(tab.fpv_look_pitch_off, 0.0);

        // 时间轴点击/拖动：暂停并复位
        tab.playing = true;
        tab.fpv_look_pitch_off = 14.0;
        tab.seek_timeline(12.0, seq.duration_ms as f32);
        assert!(!tab.playing);
        assert!((tab.playhead_ms - 12.0).abs() < 1e-3);
        assert_eq!(tab.fpv_look_pitch_off, 0.0);
    }

    #[test]
    fn test_paused_free_look_canvas_click_never_toggles_play() {
        let mut tab = ReplayTab::new();
        tab.playing = false;
        tab.playhead_ms = 4321.0;
        tab.fpv_look_yaw_off = 20.0;
        assert!(
            !tab.canvas_click_toggles_play(),
            "暂停 + 自由环顾状态下单击不得触发播放开关（双击回正的第一击必须无副作用）"
        );
        tab.reset_fpv_free_look();
        assert!(
            tab.canvas_click_toggles_play(),
            "回正后单击恢复播放切换能力"
        );
        assert!(!tab.playing);
        assert!((tab.playhead_ms - 4321.0).abs() < 1e-3);
    }

    #[test]
    fn test_paused_free_look_double_click_resets_without_toggling_play() {
        let seq = ReplaySequence::build(&sample_replay(triple_frames()));
        let report = AiCoachSessionReport::default();
        let path = std::path::Path::new("run_a.json");
        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        let mut tab = ReplayTab::new();
        tab.sync_session(seq.duration_ms as f32, Some(path));
        tab.playing = false;
        tab.playhead_ms = 12.0;
        tab.fpv_look_yaw_off = 20.0;
        tab.fpv_look_pitch_off = -6.0;

        let click_pos = Pos2::new(550.0, 350.0);
        let render = |tab: &mut ReplayTab, events: Vec<egui::Event>, time: f64| {
            let mut shot = None;
            let mut replay_shot = None;
            let mut req_tab = None;
            let mut req_session = None;
            let mut req_rating = false;
            let mut req_jump = None;
            let mut ctx_state = TabSharedContext {
                selected_shot_id: &mut shot,
                requested_replay_shot: &mut replay_shot,
                requested_tab: &mut req_tab,
                requested_session_path: &mut req_session,
                current_session_path: Some(path),
                all_sessions: &[],
                lang: UiLang::Zh,
                is_simple_mode: false,
                insights: None,
                requested_rating_page: &mut req_rating,
                requested_shot_jump: &mut req_jump,
                is_aggregated_view: false,
                aggregated_run_count: 1,
                replay: Some(&seq),
                replay_error: None,
                compare_report: None,
                compare_replay: None,
            };
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 820.0))),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        tab.ui(ui, &report, &mut ctx_state);
                    });
                },
            );
        };
        let click_events = || {
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };

        render(&mut tab, vec![], 1.00);
        render(&mut tab, click_events(), 1.10);
        assert!(!tab.playing, "双击回正的第一击不得触发 toggle_play");
        assert!((tab.playhead_ms - 12.0).abs() < 1e-3, "播放头不得移动");
        assert!(tab.fpv_free_look_active(), "第一击后仍应保持自由环顾状态");

        render(&mut tab, click_events(), 1.20);
        assert!(!tab.playing, "双击回正后必须保持暂停状态");
        assert!((tab.playhead_ms - 12.0).abs() < 1e-3);
        assert!(
            !tab.fpv_free_look_active(),
            "双击必须把自由环顾偏移复位为零"
        );
    }

    #[test]
    fn test_dual_compare_spatial_overlay_and_narrow_large_font_render_cleanly() {
        let seq = ReplaySequence::build(&sample_replay(triple_frames()));
        let cmp_seq = ReplaySequence::build(&sample_replay(triple_frames()));
        let report = AiCoachSessionReport::default();
        let path = std::path::Path::new("run_a.json");

        for (lang, font_scale, size, expect_compact) in [
            (UiLang::Zh, 1.0_f32, Vec2::new(1100.0, 820.0), false),
            (UiLang::Zh, 1.35_f32, Vec2::new(900.0, 760.0), true),
            (UiLang::En, 1.35_f32, Vec2::new(900.0, 760.0), true),
        ] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            // 先以 1.0 建立上一帧视口，再切真实 zoom_factor；否则 egui 会按默认 10000pt 视口缩放首帧
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                },
                |_ctx| {},
            );
            // 走真实字体放大逻辑（zoom_factor 同步缩放字体与逻辑视口），而不是只改像素密度
            let applied = crate::gui::settings::apply_ui_font_scale_for_test(&ctx, font_scale);
            assert!(
                (applied - font_scale).abs() < 1e-3,
                "字体缩放应被规范化为 {font_scale}，实际 {applied}"
            );

            let mut tab = ReplayTab::new();
            tab.compare_sync_enabled = true;
            tab.spatial_overlay_mode = SpatialOverlayMode::AllShots;
            tab.bg_source = BgColorSource::CustomColor;
            tab.custom_target_rgb = [255, 190, 40];
            // 必须先同步会话/对比局身份，再设置环顾偏移；
            // 否则 ui() 首次 sync_session/sync_compare_session 会清零偏移，旧测试因此假绿。
            tab.sync_session(seq.duration_ms.max(cmp_seq.duration_ms) as f32, Some(path));
            tab.sync_compare_session(Some(&cmp_seq));
            tab.fpv_look_yaw_off = 15.0;
            tab.fpv_look_pitch_off = -8.0;

            let mut ctx_state = TabSharedContext {
                selected_shot_id: &mut None,
                requested_replay_shot: &mut None,
                requested_tab: &mut None,
                requested_session_path: &mut None,
                current_session_path: Some(path),
                all_sessions: &[],
                lang,
                is_simple_mode: false,
                insights: None,
                requested_rating_page: &mut false,
                requested_shot_jump: &mut None,
                is_aggregated_view: false,
                aggregated_run_count: 1,
                replay: Some(&seq),
                replay_error: None,
                compare_report: Some(&report),
                compare_replay: Some(&cmp_seq),
            };
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        tab.ui(ui, &report, &mut ctx_state);
                    });
                },
            );
            assert!(!out.shapes.is_empty());

            let screen = Rect::from_min_size(Pos2::ZERO, size / applied);
            let badges: Vec<(String, Rect)> = out
                .shapes
                .iter()
                .filter_map(|clipped| {
                    let egui::epaint::Shape::Text(t) = &clipped.shape else {
                        return None;
                    };
                    let text = t.galley.text();
                    if !(text.contains("自由环顾") || text.contains("Free Look")) {
                        return None;
                    }
                    Some((
                        text.to_string(),
                        Rect::from_min_size(t.pos, t.galley.size()),
                    ))
                })
                .collect();
            assert_eq!(
                badges.len(),
                2,
                "双栏都应真实绘出自由环顾角标，实际 {:?}",
                badges
            );
            for (text, rect) in &badges {
                assert!(
                    screen.expand(1.0).contains_rect(*rect),
                    "环顾角标越出有效视口: text={text:?}, rect={rect:?}, screen={screen:?}"
                );
                assert!(
                    rect.top() > screen.center().y,
                    "环顾角标应位于底部独立行，避免与顶行 HUD/场景名重叠: {rect:?}"
                );
                let is_full = text.contains("拖拽") || text.contains("Drag");
                assert_eq!(
                    is_full, !expect_compact,
                    "窄栏必须使用短文案，宽栏使用完整文案: {text:?}"
                );
            }
            let left_count = badges
                .iter()
                .filter(|(_, rect)| rect.center().x < screen.center().x)
                .count();
            assert_eq!(left_count, 1, "左右两栏应各绘出一个环顾角标: {badges:?}");
            for (text, rect) in &badges {
                if rect.center().x < screen.center().x {
                    assert!(
                        rect.right() <= screen.center().x,
                        "左栏角标不得跨越分隔线: {text:?}, rect={rect:?}"
                    );
                } else {
                    assert!(
                        rect.left() >= screen.center().x,
                        "右栏角标不得跨越分隔线: {text:?}, rect={rect:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn test_dual_pane_ultrawide_letterbox_excluded_from_fpv_hit_test() {
        let single = Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 400.0));
        // 单栏宽 1200、高 400（宽高比 3.0 > 2.10），居中裁剪 16:9 有效视口约 [244..955]
        let left_view = Rect::from_min_size(Pos2::new(0.0, 26.0), Vec2::new(1200.0, 400.0));
        let right_view = Rect::from_min_size(Pos2::new(1206.0, 26.0), Vec2::new(1200.0, 400.0));
        assert!(
            !fpv_view_contains(Pos2::new(40.0, 200.0), true, single, left_view, right_view),
            "左栏超宽留边区域不得触发 3D 拖拽"
        );
        assert!(
            fpv_view_contains(Pos2::new(600.0, 200.0), true, single, left_view, right_view),
            "左栏有效 16:9 视口内应允许 3D 拖拽"
        );
        assert!(
            !fpv_view_contains(Pos2::new(1240.0, 200.0), true, single, left_view, right_view),
            "右栏超宽留边区域不得触发 3D 拖拽"
        );
    }

    #[test]
    fn test_recent_markers_only_suppress_events_actually_drawn_in_viewport() {
        let frames: Vec<ReplayFrameTuple> = (0..=700)
            .map(|i| {
                ReplayFrameTuple(
                    if i == 0 { 0 } else { 10 },
                    0,
                    0,
                    1,
                    if i == 0 { vec![1] } else { vec![] },
                    vec![],
                )
            })
            .collect();
        let events: Vec<ReplayCombatEvent> = (0..700)
            .map(|i| ReplayCombatEvent {
                t_offset_ms: i * 10,
                event_kind: KIND_MISS,
                target_uid: 1,
                plane_du_mm: 0,
                plane_dv_mm: 0,
                pitch_centi_deg: 0,
                yaw_centi_deg: 0,
            })
            .collect();
        let raw = SessionReplayData {
            source_start_ms: None,
            replay_version: crate::types::REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "MarkerDedup".to_string(),
            session_start_utc_ms: 0,
            duration_ms: 7000,
            base_interval_ms: 10,
            cam_origin_cm: [0, 0, 0],
            cam_keys: vec![(0, [0, 0, 0])],
            target_catalog: vec![ReplayTargetMeta {
                target_uid: 1,
                collider_kind: replay_collider_kind::SPHERE,
                radius_cm: 50.0,
                half_height_cm: 50.0,
                anchor_pos_cm: [500, 0, 0],
            }],
            frames,
            events,
            is_truncated_window: false,
            map_boxes: vec![],
        };
        let seq = ReplaySequence::build(&raw);
        assert_eq!(seq.events.len(), 700);
        assert_eq!(seq.spatial_overlay.points.len(), 600);

        // 1) 正向视口绘制后，仅抑制本帧实际绘出的 600 条，预算外 100 条保留
        let ctx = egui::Context::default();
        let mut drawn = std::collections::HashSet::new();
        let cam_forward = FpvViewCamera {
            pos: [0.0, 0.0, 0.0],
            pitch_deg: 0.0,
            yaw_deg: 0.0,
            is_free_look: false,
        };
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    drawn = paint_spatial_heatmap_3d(
                        ui.painter(),
                        ui.max_rect(),
                        &seq.spatial_overlay,
                        cam_forward,
                        103.0,
                        SpatialOverlayMode::MissesOnly,
                    );
                });
            },
        );
        assert_eq!(drawn.len(), 600);
        let visible = recent_event_marker_indices(&seq, &drawn, 7000.0, 10_000.0);
        assert_eq!(visible.len(), 100);
        assert!(visible.iter().all(|i| !drawn.contains(i)));

        // 2) 玩家前移到 x=600cm 后，x=500cm 的旧热点落到相机背后（paint_spatial_heatmap_3d 返回空集），
        //    第 7 步近期标记必须全部保留，不得误吞。
        let cam_past = FpvViewCamera {
            pos: [600.0, 0.0, 0.0],
            pitch_deg: 0.0,
            yaw_deg: 0.0,
            is_free_look: false,
        };
        let mut drawn_past = std::collections::HashSet::new();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    drawn_past = paint_spatial_heatmap_3d(
                        ui.painter(),
                        ui.max_rect(),
                        &seq.spatial_overlay,
                        cam_past,
                        103.0,
                        SpatialOverlayMode::MissesOnly,
                    );
                });
            },
        );
        assert!(drawn_past.is_empty());
        let visible_past = recent_event_marker_indices(&seq, &drawn_past, 7000.0, 10_000.0);
        assert_eq!(visible_past.len(), 700);
    }

    /// QA-BUG-020：底部「上一/下一空枪、上/下次击杀」走 `jump_to_event`，未清空
    /// `trace2d_selected_kill`；2D 轨迹模式下残留的选中击杀区间循环会把播放头拉回击杀起点，
    /// 使跳转按钮失效（其它导航入口均已显式清空）。
    #[test]
    fn qa_bug_020_jump_to_event_must_clear_trace2d_selected_kill() {
        let mut replay = sample_replay(triple_frames());
        replay.events.push(ReplayCombatEvent {
            t_offset_ms: 5000,
            event_kind: KIND_KILL,
            target_uid: 1,
            plane_du_mm: 0,
            plane_dv_mm: 0,
            pitch_centi_deg: 0,
            yaw_centi_deg: 0,
        });
        let seq = ReplaySequence::build(&replay);
        let mut tab = ReplayTab::new();
        tab.trace2d_selected_kill = Some(7);
        tab.playhead_ms = 1000.0;
        tab.jump_to_event(&seq, KIND_KILL, true, MISS_LEAD_MS, true);
        println!(
            "[QA-BUG-020] playhead={} selected_kill={:?}",
            tab.playhead_ms, tab.trace2d_selected_kill
        );
        assert!(
            tab.trace2d_selected_kill.is_none(),
            "jump_to_event 后 trace2d_selected_kill 仍为 {:?}，2D 模式会继续按选中击杀区间循环并覆盖跳转结果",
            tab.trace2d_selected_kill
        );
    }

    /// QA-BUG-021：双局并排回放 900×760@1.35x 下，两栏各自约 330pt 宽，
    /// 页眉左文本（角色 + Score + Acc + 时间戳）无像素省略，右时钟右对齐压住左文本。
    #[test]
    fn qa_bug_021_dual_replay_header_texts_must_not_overlap_narrow_large_font() {
        let seq = ReplaySequence::build(&sample_replay(triple_frames()));
        let cmp_seq = ReplaySequence::build(&sample_replay(triple_frames()));
        let mut report = AiCoachSessionReport::default();
        report.session_meta.timestamp_utc = "2026-12-15T12:00:00Z".to_string();
        report.session_meta.integrity_check.official_score = 1234.5;
        report.overall_summary.accuracy_pct = 85.2;
        let path = std::path::Path::new("run_a.json");
        let size = Vec2::new(900.0, 760.0);

        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            },
            |_ctx| {},
        );
        let applied = crate::gui::settings::apply_ui_font_scale_for_test(&ctx, 1.35);
        assert!((applied - 1.35).abs() < 1e-3);
        let mut tab = ReplayTab::new();
        tab.compare_sync_enabled = true;
        tab.sync_session(seq.duration_ms.max(cmp_seq.duration_ms) as f32, Some(path));
        tab.sync_compare_session(Some(&cmp_seq));
        let mut ctx_state = TabSharedContext {
            selected_shot_id: &mut None,
            requested_replay_shot: &mut None,
            requested_tab: &mut None,
            requested_session_path: &mut None,
            current_session_path: Some(path),
            all_sessions: &[],
            lang: UiLang::Zh,
            is_simple_mode: false,
            insights: None,
            requested_rating_page: &mut false,
            requested_shot_jump: &mut None,
            is_aggregated_view: false,
            aggregated_run_count: 1,
            replay: Some(&seq),
            replay_error: None,
            compare_report: Some(&report),
            compare_replay: Some(&cmp_seq),
        };
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tab.ui(ui, &report, &mut ctx_state);
                });
            },
        );
        let mut header_rects: Vec<(String, Rect)> = Vec::new();
        let mut clock_rects: Vec<(String, Rect)> = Vec::new();
        fn walk(
            shape: &egui::Shape,
            headers: &mut Vec<(String, Rect)>,
            clocks: &mut Vec<(String, Rect)>,
        ) {
            match shape {
                egui::Shape::Vec(items) => {
                    for item in items {
                        walk(item, headers, clocks);
                    }
                }
                egui::Shape::Text(t) => {
                    let text = t.galley.text().to_string();
                    let rect = Rect::from_min_size(
                        t.pos,
                        t.galley.size(),
                    );
                    if text.contains("当前对局") || text.contains("对比基准") {
                        headers.push((text, rect));
                    } else if text.starts_with("00:") && text.contains('/') {
                        clocks.push((text, rect));
                    }
                }
                _ => {}
            }
        }
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut header_rects, &mut clock_rects);
        }
        println!(
            "[QA-BUG-021] headers={:?} clocks={:?}",
            header_rects, clock_rects
        );
        assert!(!header_rects.is_empty() && !clock_rects.is_empty());
        for (h_text, h_rect) in &header_rects {
            for (c_text, c_rect) in &clock_rects {
                if (h_rect.center().y - c_rect.center().y).abs() < 8.0 {
                    assert!(
                        !h_rect.intersects(*c_rect),
                        "双栏回放页眉在 900×760@1.35x 重叠：header={h_text:?} {h_rect:?} vs clock={c_text:?} {c_rect:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn qa_bug_021_fpv_hud_and_legend_must_fit_narrow_large_font() {
        let mut replay = sample_replay(triple_frames());
        replay.scenario_name = "Very Long Scenario Name With Many Characters For Narrow Dual Replay Pane".to_string();
        let seq = ReplaySequence::build(&replay);
        let frame = seq.sample_at(0.0).expect("应能采样首帧");

        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        let size = Vec2::new(320.0, 260.0);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            },
            |_| {},
        );
        let applied = crate::gui::settings::apply_ui_font_scale_for_test(&ctx, 1.35);
        assert!((applied - 1.35).abs() < 1e-3);

        let hud_rect = Rect::from_min_size(Pos2::ZERO, size);
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(hud_rect),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    paint_fpv_hud_and_legend(
                        ui.painter(),
                        hud_rect,
                        &seq,
                        &frame,
                        250.0,
                        103.0,
                        FpvVisualConfig {
                            show_room_scene: true,
                            wall_rgb: [40, 44, 52],
                            floor_rgb: [30, 34, 40],
                            sky_rgb: [18, 20, 26],
                            target_override_rgb: None,
                            trail_mode: TrailGradientMode::VelocityGradient,
                            show_next_kill_line: true,
                            spatial_overlay_mode: SpatialOverlayMode::Off,
                            fpv_look_yaw_off: 0.0,
                            fpv_look_pitch_off: 0.0,
                        },
                        UiLang::Zh,
                    );
                });
            },
        );
        let mut texts: Vec<(String, Rect)> = Vec::new();
        fn collect(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
            match shape {
                egui::Shape::Vec(v) => {
                    for s in v {
                        collect(s, out);
                    }
                }
                egui::Shape::Text(t) => {
                    out.push((t.galley.text().to_string(), Rect::from_min_size(t.pos, t.galley.size())));
                }
                _ => {}
            }
        }
        for clipped in &out.shapes {
            collect(&clipped.shape, &mut texts);
        }
        assert!(texts.len() >= 4, "应绘制 HUD 与图例文本: {texts:?}");
        for (txt, r) in &texts {
            assert!(
                r.right() <= hud_rect.right() + 0.5 && r.left() >= hud_rect.left() - 0.5,
                "FPV HUD/图例越界: {txt:?} {r:?} vs {hud_rect:?}"
            );
        }
        for i in 0..texts.len() {
            for j in (i + 1)..texts.len() {
                if (texts[i].1.center().y - texts[j].1.center().y).abs() < 8.0 {
                    assert!(
                        !texts[i].1.intersects(texts[j].1),
                        "FPV HUD 同行文本重叠: {:?} vs {:?}",
                        texts[i],
                        texts[j]
                    );
                }
            }
        }
    }
}
