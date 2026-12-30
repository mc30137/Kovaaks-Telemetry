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

mod fpv_paint;
mod panel_ui;
mod paint_primitives;
mod view_speed_plot;
mod trace_paint;
use fpv_paint::*;
use paint_primitives::*;
use trace_paint::*;
// 截图回归直接读取实际渲染用的调色值，不另维护测试分支。
#[cfg(test)]
pub(crate) use fpv_paint::replay_label_colors;
pub use paint_primitives::{aimlabs_speed_gradient_color, aimlabs_time_gradient_color};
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
use crate::gui::widgets::{
    draw_dashed_circle, draw_dashed_line, paint_caret_down, paint_left_accent_bar,
    render_filter_segments, CARD_ROUNDING, INSET_ROUNDING,
};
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
    /// 最佳赛段慢放区间（秒转毫秒，会话内瞬态状态，不写盘）
    window_loop_range: Option<(f32, f32)>,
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
            window_loop_range: None,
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

    /// 显式复位回放会话状态（跨官方局返回原局或切换目录/清空选局时必须调用）。
    pub(crate) fn reset_session(&mut self) {
        self.last_session = None;
        self.playhead_ms = 0.0;
        self.playing = false;
        self.reset_fpv_free_look();
        self.trace2d_zoom = 1.0;
        self.trace2d_center = None;
        self.trace2d_selected_kill = None;
        self.window_loop_range = None;
    }

    /// 对局切换时复位播放状态，避免沿用上一局的播放头
    fn sync_session(&mut self, dur_ms: f32, path: Option<&std::path::Path>) {
        if self.last_session.as_deref() != path {
            self.reset_session();
            self.last_session = path.map(|p| p.to_path_buf());
        }
        let safe_dur = if dur_ms.is_finite() { dur_ms.max(0.0) } else { 0.0 };
        let safe_head = if self.playhead_ms.is_finite() { self.playhead_ms } else { 0.0 };
        self.playhead_ms = safe_head.clamp(0.0, safe_dur);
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
        self.window_loop_range = None;
        let safe_dur = if dur_ms.is_finite() { dur_ms.max(0.0) } else { 0.0 };
        let next = self.playhead_ms + delta_ms;
        self.playhead_ms = if next.is_finite() { next } else { 0.0 }.clamp(0.0, safe_dur);
        self.reset_fpv_free_look();
    }

    /// 时间轴点击/拖动定位：暂停播放并复位自由环顾
    fn seek_timeline(&mut self, t_ms: f32, dur_ms: f32) {
        let safe_dur = if dur_ms.is_finite() { dur_ms.max(0.0) } else { 0.0 };
        self.playhead_ms = if t_ms.is_finite() { t_ms } else { 0.0 }.clamp(0.0, safe_dur);
        self.playing = false;
        self.window_loop_range = None;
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
            self.window_loop_range = None;
            self.playhead_ms = (t - 600.0).max(0.0);
            self.speed_idx = 0;
            self.start_playing();
        }
    }

    /// 定位到指定时间窗口 `[start_sec, end_sec]`，按四分之一速度循环慢放（自动处理截短侧车偏移）。
    pub(crate) fn jump_to_window_slowmo(
        &mut self,
        start_sec: u32,
        end_sec: u32,
        report: &AiCoachSessionReport,
        replay: &ReplaySequence,
    ) {
        if let Some((s_ms, e_ms)) = replay.window_time_ms(start_sec, end_sec, report) {
            self.trace2d_selected_kill = None;
            self.playhead_ms = s_ms;
            self.speed_idx = 0;
            self.window_loop_range = Some((s_ms, e_ms));
            self.start_playing();
        }
    }

    /// The legacy peak/trough shortcuts are one-way jumps, not personal-best loops.
    fn jump_to_performance_window(&mut self, time_ms: f32, speed_idx: usize) {
        self.trace2d_selected_kill = None;
        self.window_loop_range = None;
        self.playhead_ms = time_ms;
        self.speed_idx = speed_idx;
        self.start_playing();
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
        self.window_loop_range = None;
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

    pub(super) fn pause_for_background(&mut self) {
        self.playing = false;
    }

    fn advance(&mut self, ui: &egui::Ui, dur_ms: f32, loop_range: Option<(f32, f32)>) {
        if !super::motion::foreground(ui.ctx()) {
            self.pause_for_background();
            return;
        }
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
        if self.playing {
            ui.ctx().request_repaint();
        }
    }

    fn display_options(&mut self, ui: &mut egui::Ui, lang: UiLang) {
        ui.spacing_mut().item_spacing.y = 6.;
        let fpv = self.mode == ReplayViewMode::Fpv;
        if !fpv {
            ui.label(RichText::new(tr(lang, "轨迹范围", "Trace history")).bold());
            render_filter_segments(ui, &mut self.trace2d_trail_scope, &[
                (Trace2DTrailScope::Full, tr(lang, "完整", "Full")),
                (Trace2DTrailScope::Last2s, tr(lang, "最近 2 秒", "Last 2s")),
                (Trace2DTrailScope::ShortWindow, tr(lang, "短尾迹", "Short")),
            ], false);
        }
        if fpv || self.trace2d_trail_scope == Trace2DTrailScope::ShortWindow {
            ui.label(RichText::new(tr(lang, "尾迹时长", "Trail length")).bold());
            render_filter_segments(ui, &mut self.trail_idx,
                &[(0, "180 ms"), (1, "320 ms"), (2, "550 ms")], false);
        }
        if fpv {
            render_filter_segments(ui, &mut self.trail_mode, &[
                (TrailGradientMode::VelocityGradient, tr(lang, "速度渐变", "Velocity gradient")),
                (TrailGradientMode::TimeRainbow, tr(lang, "时间渐变", "Time gradient")),
            ], false);
        } else {
            render_filter_segments(ui, &mut self.trace2d_color_mode, &[
                (Trace2DColorMode::RefleksBlueRed, tr(lang, "蓝红渐变", "Blue to red")),
                (Trace2DColorMode::VelocityHeat, tr(lang, "速度热力", "Velocity heat")),
            ], false);
        }
        ui.checkbox(&mut self.show_next_kill_line, tr(lang, "下一目标连线", "Guide to next kill"));
        if fpv {
            ui.checkbox(&mut self.show_room_scene, tr(lang, "3D 靶场空间", "3D range"));
            ui.horizontal_wrapped(|ui| {
                ui.label(tr(lang, "落点热点叠加", "Shot overlay"));
                if ui.button(self.spatial_overlay_mode.button_label(lang)).clicked() {
                    self.spatial_overlay_mode = self.spatial_overlay_mode.next();
                }
                if ui.button(format!("FOV {:.0}°", self.hfov())).clicked() {
                    self.fov_idx = (self.fov_idx + 1) % FOV_STEPS.len();
                }
            });
            ui.separator();
            ui.label(RichText::new(tr(lang, "场景配色", "Scene palette")).bold())
                .on_hover_text(&self.kovaaks_palette.source_label);
            render_filter_segments(ui, &mut self.bg_source, &[
                (BgColorSource::KovaaksSync, tr(lang, "跟随 KovaaK's", "KovaaK's")),
                (BgColorSource::CustomColor, tr(lang, "自定义", "Custom")),
            ], false);
            if self.bg_source == BgColorSource::CustomColor {
                ui.horizontal_wrapped(|ui| {
                    for (name, rgb) in [
                        (tr(lang, "墙", "Wall"), &mut self.custom_wall_rgb),
                        (tr(lang, "地", "Floor"), &mut self.custom_floor_rgb),
                        (tr(lang, "天", "Sky"), &mut self.custom_sky_rgb),
                        (tr(lang, "目标", "Target"), &mut self.custom_target_rgb),
                    ] {
                        ui.label(name);
                        ui.color_edit_button_srgb(rgb);
                    }
                    if ui.small_button(tr(lang, "重置配色", "Reset colors")).clicked() {
                        self.custom_wall_rgb = self.kovaaks_palette.wall_rgb;
                        self.custom_floor_rgb = self.kovaaks_palette.floor_rgb;
                        self.custom_sky_rgb = self.kovaaks_palette.sky_rgb;
                        self.custom_target_rgb = self.kovaaks_palette.target_rgb.unwrap_or(DEFAULT_TARGET_RGB);
                    }
                });
            }
        } else {
            ui.checkbox(&mut self.trace2d_auto_follow, tr(lang, "跟随准星", "Follow crosshair"));
            ui.checkbox(&mut self.trace2d_show_targets, tr(lang, "显示目标投影", "Show projected targets"));
            ui.label(RichText::new(tr(lang, "射击标记", "Shot markers")).bold());
            render_filter_segments(ui, &mut self.trace2d_click_mode, &[
                (Trace2DClickMode::All, tr(lang, "全部", "All")),
                (Trace2DClickMode::KillsAndMisses, tr(lang, "击杀 / 空枪", "Kills / misses")),
                (Trace2DClickMode::None, tr(lang, "关闭", "Off")),
            ], false);
            if ui.button(tr(lang, "复位视角并取消击杀高亮", "Reset view and kill selection")).clicked() {
                self.trace2d_zoom = 1.;
                self.trace2d_center = None;
                self.trace2d_auto_follow = false;
                self.trace2d_selected_kill = None;
            }
        }
    }

    fn display_menu(&mut self, ui: &mut egui::Ui, lang: UiLang, sequence_id: u64) {
        use crate::gui::motion::{panel_reveal, MotionTokens};
        let id = ui.make_persistent_id(("replay_display_options", sequence_id));
        let frame = ui.ctx().frame_nr();
        // 离开当前标签或切换对局后，下一次进入时不恢复旧浮层。
        let mut open = ui.data(|d| d.get_temp::<u64>(id)).is_some_and(|last| last + 1 == frame);
        let (rect, trigger) = ui.allocate_exact_size(Vec2::new(94., 26.), Sense::click());
        if trigger.clicked() {
            open = !open;
            ui.data_mut(|d| d.remove::<(egui::Id, f64)>(id.with("reveal")));
        }
        let label = tr(lang, "显示选项", "Display");
        trigger.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label));
        let bg = if open || trigger.hovered() { palette::BG_RAISED } else { palette::BG_CARD_ALT };
        ui.painter().rect_filled(rect, INSET_ROUNDING, bg);
        ui.painter().text(rect.center() - Vec2::new(7., 0.), Align2::CENTER_CENTER,
            label, FontId::proportional(12.), palette::TEXT_PRIMARY);
        paint_caret_down(ui.painter(), rect.right_center() - Vec2::new(13., 0.), 7., palette::TEXT_SECONDARY);
        let trigger = trigger.on_hover_cursor(egui::CursorIcon::PointingHand);
        if !open || !ui.is_rect_visible(rect) || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        let (alpha, dy) = panel_reveal(ui.ctx(), id.with("reveal"), trigger.id, MotionTokens::POPOVER_SEC);
        let picker_open = ui.memory(|m| m.any_popup_open());
        let panel = egui::Area::new(id.with("panel"))
            .order(egui::Order::Foreground)
            .movable(false)
            .pivot(Align2::RIGHT_TOP)
            .fixed_pos(rect.right_bottom() + Vec2::new(0., 6. - dy))
            .show(ui.ctx(), |ui| {
                ui.set_opacity(alpha);
                egui::Frame::popup(ui.style())
                    .fill(palette::BG_CARD)
                    .rounding(CARD_ROUNDING)
                    .stroke(Stroke::new(1., palette::BORDER_SUBTLE))
                    .inner_margin(Margin::same(12.))
                    .show(ui, |ui| {
                        ui.set_width((ui.ctx().screen_rect().width() - 40.).clamp(150., 292.));
                        egui::ScrollArea::vertical()
                            .max_height((ui.ctx().screen_rect().height() - 48.).max(80.))
                            .show(ui, |ui| self.display_options(ui, lang));
                    });
            });
        if trigger.clicked() || picker_open || !panel.response.clicked_elsewhere() {
            ui.data_mut(|d| d.insert_temp(id, frame));
        }
    }
}

/// 将毫秒数格式化为 CS2 Demo 进度条风格的时间字符串 `MM:SS.dd`（百分之一秒精度）。
pub fn format_cs2_time_ms(ms: f32) -> String {
    if !ms.is_finite() || ms <= 0.0 {
        return "00:00.00".to_string();
    }
    let clamped = ms.round() as u64;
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
        if let Some((start_sec, end_sec)) = ctx_state.requested_replay_window.take() {
            self.jump_to_window_slowmo(start_sec, end_sec, report, seq);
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
        if selected_kill_seg.is_some() {
            self.window_loop_range = None;
        }
        let loop_range = selected_kill_seg
            .map(|k| (k.start_ms, k.end_ms))
            .or(self.window_loop_range);
        self.advance(ui, effective_dur_ms, loop_range);

        view_speed_plot::show(ui, lang, seq, self.playhead_ms);
        let now_secs = ui.input(|i| i.time);
        let panel_top_y = ui.cursor().top();

        self.render_replay_commands(
            ui, seq, compare_seq, ctx_state.compare_report.is_some(), lang, effective_dur_ms,
        );
        self.render_issue_strip(
            ui, seq, report, ctx_state.insights, ctx_state.is_aggregated_view, lang,
        );
        self.render_replay_canvas(
            ui,
            panel_ui::ReplayCanvasView {
                seq,
                report,
                compare_seq,
                compare_report: ctx_state.compare_report,
                dual_active,
                effective_dur_ms,
                selected_kill_seg,
                lang,
                now_secs,
                panel_top_y,
            },
        );
        // ---- 2D 轨迹底部击杀路径分析条（仅 2D 轨迹模式且存在击杀时显示） ----
        if self.mode == ReplayViewMode::Trace2D && !seq.trace_2d_kills.is_empty() {
            self.render_trace2d_kill_strip(ui, seq, lang);
            ui.add_space(4.0);
        }

        self.render_replay_timeline(ui, report, seq, effective_dur_ms, lang, loop_range);
    }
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
    fn paint_cs2_timeline(
        &self,
        painter: &egui::Painter,
        outer: Rect,
        seq: &ReplaySequence,
        dur_ms_override: f32,
        lang: UiLang,
    ) -> (Option<usize>, Option<f32>) {
        let mut hovered_event = None;
        let mut hovered_time_ms = None;
        let track = timeline_track_rect(outer);
        let safe_override = if dur_ms_override.is_finite() {
            dur_ms_override
        } else {
            0.0
        };
        let dur_ms = safe_override.max(seq.duration_ms as f32).max(1.0);

        // 1. 轨道槽与已播放进度填充
        painter.rect_filled(track, 4.0, Color32::from_rgb(18, 21, 27));
        painter.rect_stroke(track, 4.0, Stroke::new(1.0, palette::BORDER));

        let frac = if self.playhead_ms.is_finite() {
            (self.playhead_ms / dur_ms).clamp(0.0, 1.0)
        } else {
            0.0
        };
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
        const MAX_RULER_TICKS: u32 = 240;
        let dur_sec_f = (dur_ms / 1000.0).ceil();
        let dur_sec = if dur_sec_f.is_finite() && dur_sec_f >= 0.0 {
            dur_sec_f.min(u32::MAX as f32) as u32
        } else {
            0
        };
        let (mut major_step_s, mut minor_step_s) = if dur_sec <= 25 {
            (5u32, 1u32)
        } else if dur_sec <= 75 {
            (10u32, 2u32)
        } else if dur_sec <= 180 {
            (15u32, 5u32)
        } else {
            (30u32, 10u32)
        };
        if dur_sec / minor_step_s.max(1) > MAX_RULER_TICKS {
            let scaled = (dur_sec / MAX_RULER_TICKS).max(1);
            minor_step_s = scaled;
            major_step_s = scaled.saturating_mul(3).max(scaled);
        }

        let mut s = 0u32;
        let mut ticks = 0u32;
        while s <= dur_sec && ticks <= MAX_RULER_TICKS {
            let t_ms = (s as f32) * 1000.0;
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
            let Some(next_s) = s.checked_add(minor_step_s.max(1)) else {
                break;
            };
            s = next_s;
            ticks = ticks.saturating_add(1);
        }

        // 3. 战斗事件标记（Kill 贴顶金色菱形旗标、Miss 轨道内下沿品红点、Hit 绿细线）
        let pointer_pos = painter.ctx().pointer_hover_pos();
        let mut best_hover_dist = 5.5_f32;
        for (idx, e) in seq.events.iter().enumerate() {
            let x = track.left() + track.width() * (e.t_offset_ms as f32 / dur_ms).clamp(0.0, 1.0);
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
                        hovered_event = Some(idx);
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
                hovered_time_ms = Some(h_ms);

                painter.line_segment(
                    [
                        Pos2::new(hx, track.top() - 4.0),
                        Pos2::new(hx, track.bottom() + 4.0),
                    ],
                    Stroke::new(1.2, palette::tint(Color32::from_rgb(241, 245, 249), 170)),
                );

                let tip_text = if let Some(ev_idx) = hovered_event {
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
                let pill_min = track.left() + pill_w * 0.5;
                let pill_max = track.right() - pill_w * 0.5;
                let pill_x = if pill_min <= pill_max {
                    hx.clamp(pill_min, pill_max)
                } else {
                    track.center().x
                };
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
        (hovered_event, hovered_time_ms)
    }
}

#[cfg(test)]
mod tests;

#[test]
fn slow_motion_requests_immediate_frames_only_while_playing() {
    use std::time::Duration;
    let ctx = egui::Context::default();
    let mut tab = ReplayTab::new();
    tab.speed_idx = 0;
    for _ in 0..3 {
        let _ = ctx.run(Default::default(), |_| {});
    }
    let frame = |tab: &mut ReplayTab, duration| {
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| tab.advance(ui, duration, None));
        });
        out.viewport_output[&egui::ViewportId::ROOT].repaint_delay
    };
    tab.start_playing();
    assert_eq!(frame(&mut tab, 1.), Duration::MAX);
    assert_eq!(tab.playhead_ms, 1.);
    tab.start_playing();
    assert_eq!(frame(&mut tab, 1000.), Duration::ZERO);
    assert!((tab.playhead_ms - 1. - 250. / 60.).abs() < 0.001);
}

#[cfg(test)]
mod display_menu_tests {
    use super::*;

    #[test]
    fn replay_panel_options_stay_open_for_edits_and_close_outside() {
        let ctx = egui::Context::default();
        let mut tab = ReplayTab::new();
        let render = |tab: &mut ReplayTab, time, click: Option<Pos2>| {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(520., 540.))),
                time: Some(time),
                ..Default::default()
            };
            if let Some(pos) = click {
                input.events.push(egui::Event::PointerMoved(pos));
                for pressed in [true, false] {
                    input.events.push(egui::Event::PointerButton {
                        pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
                    });
                }
            }
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(340.);
                        tab.display_menu(ui, UiLang::En, 1);
                    });
                });
            })
        };
        let center = |out: &egui::FullOutput, label: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() * 0.5),
                _ => None,
            })
        };
        let initial = render(&mut tab, 0., None);
        assert!(center(&initial, "320 ms").is_none());
        render(&mut tab, 0.1, Some(center(&initial, "Display").unwrap()));
        let open = render(&mut tab, 0.3, None);
        render(&mut tab, 0.4, Some(center(&open, "550 ms").unwrap()));
        assert_eq!(tab.trail_ms(), 550.);
        let edited = render(&mut tab, 0.6, None);
        assert!(center(&edited, "550 ms").is_some());
        render(&mut tab, 0.7, Some(Pos2::new(10., 480.)));
        let closed = render(&mut tab, 0.8, None);
        assert!(center(&closed, "550 ms").is_none());
    }

    #[test]
    fn w6_replay_time_format_seek_and_narrow_timeline_are_safe() {
        assert_eq!(format_cs2_time_ms(f32::NAN), "00:00.00");
        assert_eq!(format_cs2_time_ms(f32::INFINITY), "00:00.00");
        assert_eq!(format_cs2_time_ms(f32::NEG_INFINITY), "00:00.00");
        assert_eq!(format_cs2_time_ms(-50.0), "00:00.00");
        assert_eq!(format_cs2_time_ms(0.0), "00:00.00");
        assert_eq!(format_cs2_time_ms(61_250.0), "01:01.25");

        let mut tab = ReplayTab::new();
        tab.playhead_ms = f32::NAN;
        tab.sync_session(f32::INFINITY, None);
        assert_eq!(tab.playhead_ms, 0.0);
        tab.seek_timeline(f32::INFINITY, 10_000.0);
        assert_eq!(tab.playhead_ms, 0.0);
        tab.step_playhead(f32::NAN, 10_000.0);
        assert_eq!(tab.playhead_ms, 0.0);
        tab.seek_timeline(500.0, f32::NAN);
        assert_eq!(tab.playhead_ms, 0.0);

        let seq = ReplaySequence::default();
        for (w, h) in [(60.0, 48.0), (320.0, 240.0), (800.0, 600.0), (3840.0, 2160.0)] {
            for lang in [UiLang::Zh, UiLang::En] {
                for dur_override in [0.0, 60_000.0, 1e12, f32::INFINITY, f32::NAN] {
                    let ctx = egui::Context::default();
                    let input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h))),
                        events: vec![egui::Event::PointerMoved(Pos2::new(w * 0.5, 24.0))],
                        ..Default::default()
                    };
                    let _ = ctx.run(input, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let outer = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, 48.0));
                            let _ = tab.paint_cs2_timeline(ui.painter(), outer, &seq, dur_override, lang);
                        });
                    });
                }
            }
        }
    }
}
