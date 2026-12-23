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
mod helpers;
mod view_speed_plot;
mod trace_paint;
#[allow(unused_imports)]
use fpv_paint::*;
#[allow(unused_imports)]
use helpers::*;
#[allow(unused_imports)]
use trace_paint::*;
#[allow(unused_imports)]
pub(crate) use fpv_paint::replay_label_colors;
#[allow(unused_imports)]
pub use helpers::{aimlabs_speed_gradient_color, aimlabs_time_gradient_color};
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
        self.window_loop_range = None;
        self.playhead_ms = (self.playhead_ms + delta_ms).clamp(0.0, dur_ms.max(0.0));
        self.reset_fpv_free_look();
    }

    /// 时间轴点击/拖动定位：暂停播放并复位自由环顾
    fn seek_timeline(&mut self, t_ms: f32, dur_ms: f32) {
        self.playhead_ms = t_ms.clamp(0.0, dur_ms.max(0.0));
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
                                self.jump_to_performance_window(t, speed);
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

#[cfg(test)]
mod tests;
