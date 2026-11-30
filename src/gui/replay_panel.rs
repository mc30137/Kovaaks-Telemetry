//! 第 8 个标签页 —— 2D/3D 双模轻量化遥测回放（`src/gui/replay_panel.rs`）。
//!
//! # 零新增依赖的渲染策略
//! - **3D 第一人称视口**：纯投影数学（[`crate::gui::replay_math`]）+ `egui::Painter` 画线/多边形，
//!   不做 z-buffer、不做透视纹理，天球网格、球/胶囊/盒碰撞体、彗星尾迹全部由解析几何直接绘制；
//! - **2D 靶面微距**：以主目标中心为原点、`6×radius` 为画布高度，绘制靶框与 `(du, dv)` 视线偏移轨迹；
//! - **事件时间轴**：底部固定 68px，Kill 金色刻度贴顶、Miss 品红圆点贴底，支持拖动 scrubber 与
//!   「上一处/下一处空枪」「上一次/下一次击杀」跳转（Miss 自动回退 350 ms 并切 0.25× 慢放）。
//!
//! 所有回放数据来自同目录的 `*.replay.json` 侧车；缺失时只显示说明卡，不阻断其它标签页。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{
    self, Align2, Color32, FontId, Margin, Pos2, Rect, RichText, Rounding, Sense, Stroke, Vec2,
};

use crate::gui::app::{TabSharedContext, TelemetryTab};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::replay_math::{
    angular_speed_deg_s, collider_half_extent_cm, direction_from_pitch_yaw,
    project_direction_to_screen, project_ray_to_target_plane, project_world_to_screen,
    InterpolatedFrame, ReplaySequence,
};
use crate::gui::theme::palette;
use crate::gui::widgets::{draw_dashed_circle, draw_dashed_line};
use crate::types::{replay_collider_kind, AiCoachSessionReport, ReplayTargetMeta};

// ============================================================================
// 常量：配色、时间轴与工具栏度量
// ============================================================================

/// 高速拉枪（≥ 120°/s）
const TRAIL_FLICK: Color32 = Color32::from_rgb(56, 189, 248);
/// 微调（25–120°/s）
const TRAIL_MICRO: Color32 = Color32::from_rgb(250, 204, 21);
/// 稳定跟枪（< 25°/s）
const TRAIL_TRACK: Color32 = Color32::from_rgb(52, 211, 153);

const EVENT_HIT: Color32 = Color32::from_rgb(34, 197, 94);
const EVENT_MISS: Color32 = Color32::from_rgb(244, 63, 94);
const EVENT_KILL: Color32 = Color32::from_rgb(245, 158, 11);

/// 目标主体填充（暖红，暗底上可辨识且不刺眼；预乘 alpha 常量，避免 const 限制）
const TARGET_FILL: Color32 = Color32::from_rgba_premultiplied(80, 29, 30, 168);
const TARGET_STROKE: Color32 = Color32::from_rgb(248, 113, 113);

const TOOLBAR_HEIGHT: f32 = 56.0;
const TIMELINE_HEIGHT: f32 = 68.0;
const TIMELINE_TRACK_H: f32 = 30.0;

const SPEED_STEPS: [f32; 3] = [0.25, 0.5, 1.0];
const TRAIL_STEPS: [f32; 3] = [150.0, 300.0, 500.0];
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
}

impl ReplayTab {
    pub(crate) fn new() -> Self {
        Self {
            mode: ReplayViewMode::Fpv,
            playing: false,
            speed_idx: 2,
            trail_idx: 1,
            fov_idx: 1,
            playhead_ms: 0.0,
            last_session: None,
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
    fn sync_session(&mut self, seq: &ReplaySequence, path: Option<&std::path::Path>) {
        if self.last_session.as_deref() != path {
            self.last_session = path.map(|p| p.to_path_buf());
            self.playhead_ms = 0.0;
            self.playing = false;
        }
        self.playhead_ms = self.playhead_ms.clamp(0.0, seq.duration_ms as f32);
    }

    fn toggle_play(&mut self, seq: &ReplaySequence) {
        if self.playing {
            self.playing = false;
        } else {
            if self.playhead_ms >= seq.duration_ms as f32 - 1.0 {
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

    fn advance(&mut self, ui: &egui::Ui, seq: &ReplaySequence) {
        if !self.playing {
            return;
        }
        let dt = ui.input(|i| i.stable_dt).min(0.05);
        self.playhead_ms += dt * 1000.0 * self.speed();
        let dur = seq.duration_ms as f32;
        if self.playhead_ms >= dur {
            self.playhead_ms = dur;
            self.playing = false;
        }
        ui.ctx().request_repaint();
    }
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

        self.sync_session(seq, ctx_state.current_session_path);
        self.advance(ui, seq);

        let now_secs = ui.input(|i| i.time);
        let mut requested_lang: Option<UiLang> = None;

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

                    ui.add_space(4.0);
                    let play_text = if self.playing {
                        tr(lang, "⏸ 暂停", "⏸ Pause")
                    } else {
                        tr(lang, "▶ 播放", "▶ Play")
                    };
                    if pill(ui, self.playing, play_text).clicked() {
                        self.toggle_play(seq);
                    }

                    ui.add_space(4.0);
                    for (i, s) in SPEED_STEPS.iter().enumerate() {
                        let text = if *s >= 1.0 {
                            "1.0×".to_string()
                        } else {
                            format!("{s:.2}×")
                        };
                        if pill(ui, self.speed_idx == i, &text).clicked() {
                            self.speed_idx = i;
                        }
                    }

                    ui.add_space(4.0);
                    // 尾迹窗口：单按钮循环 150 → 300 → 500 ms
                    let trail_label = format!(
                        "{} {}ms",
                        tr(lang, "尾迹", "Trail"),
                        self.trail_ms() as i32
                    );
                    if pill(ui, false, &trail_label).clicked() {
                        self.trail_idx = (self.trail_idx + 1) % TRAIL_STEPS.len();
                    }

                    // FOV：单按钮循环 90 → 103 → 120°
                    if pill(ui, false, &format!("FOV {:.0}°", self.hfov())).clicked() {
                        self.fov_idx = (self.fov_idx + 1) % FOV_STEPS.len();
                    }

                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "{:.2}s / {:.2}s",
                            self.playhead_ms / 1000.0,
                            seq.duration_ms as f32 / 1000.0
                        ))
                        .size(11.0)
                        .color(palette::TEXT_SECONDARY),
                    );

                    // 语言胶囊（面板内即时切换，写回全局语言）
                    ui.add_space(4.0);
                    let lang_text = if lang == UiLang::Zh { "EN" } else { "中" };
                    if pill(ui, false, lang_text).clicked() {
                        requested_lang = Some(match lang {
                            UiLang::Zh => UiLang::En,
                            UiLang::En => UiLang::Zh,
                        });
                    }

                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!(
                            "{} {}",
                            tr(lang, "击杀", "Kills"),
                            report.overall_summary.kills_total
                        ))
                        .size(10.5)
                        .color(palette::TEXT_MUTED),
                    );
                });
            });

        // ---- 底部事件时间轴（固定 68px）----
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
                    Vec2::new(ui.available_width(), TIMELINE_TRACK_H),
                    Sense::click_and_drag(),
                );
                let mut hovered_event: Option<usize> = None;
                self.paint_timeline(&painter, scrub_resp.rect, seq, &mut hovered_event);

                // 拖动 / 点击定位
                if scrub_resp.dragged() || scrub_resp.clicked() {
                    if let Some(pos) = scrub_resp.interact_pointer_pos() {
                        let track = timeline_track_rect(scrub_resp.rect);
                        let frac = ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
                        self.playhead_ms = frac * seq.duration_ms as f32;
                        self.playing = false;
                    }
                }

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 2.0);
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
                            seq.events.iter().filter(|e| e.event_kind == KIND_MISS).count(),
                            tr(lang, "击杀", "Kill"),
                            seq.events.iter().filter(|e| e.event_kind == KIND_KILL).count(),
                        ))
                        .size(10.0)
                        .color(palette::TEXT_MUTED),
                    );

                    if let Some(idx) = hovered_event {
                        if let Some(e) = seq.events.get(idx) {
                            ui.label(
                                RichText::new(format!(
                                    "{} @ {:.2}s",
                                    event_kind_label(e.event_kind, lang),
                                    e.t_offset_ms as f32 / 1000.0
                                ))
                                .size(10.0)
                                .color(event_kind_color(e.event_kind)),
                            );
                        }
                    } else {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "拖拽时间轴可逐帧定位；空枪跳转会回退 350ms 并切 0.25× 慢放",
                                "Drag the timeline to scrub; Miss jumps rewind 350ms and switch to 0.25×",
                            ))
                            .size(10.0)
                            .color(palette::TEXT_MUTED),
                        );
                    }
                });
            });

        // ---- 中央画布（3D / 2D 双模）----
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(palette::BG_CANVAS))
            .show_inside(ui, |ui| {
                let size = Vec2::new(
                    ui.available_width().max(64.0),
                    ui.available_height().max(64.0),
                );
                let (resp, painter) = ui.allocate_painter(size, Sense::click_and_drag());
                let canvas = resp.rect;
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
                            now_secs,
                            lang,
                        ),
                        ReplayViewMode::TargetPlane => {
                            paint_target_plane(&clip, canvas, seq, &frame, self.trail_ms(), lang)
                        }
                    }
                }

                // 单击画布切换播放（不干扰拖拽）
                if resp.clicked() {
                    self.toggle_play(seq);
                }
            });

        if let Some(new_lang) = requested_lang {
            *ctx_state.requested_lang = Some(new_lang);
        }
    }
}

// ============================================================================
// 3D 第一人称视口
// ============================================================================

fn paint_fpv(
    painter: &egui::Painter,
    rect: Rect,
    seq: &ReplaySequence,
    frame: &InterpolatedFrame,
    trail_ms: f32,
    hfov: f32,
    now_secs: f64,
    lang: UiLang,
) {
    // 背景：上暗下略亮的舞台底，避免纯黑与网格糊在一起
    painter.rect_filled(rect, 0.0, Color32::from_rgb(13, 15, 19));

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

    // 天球纬线（Pitch = -60°…60°，Yaw 每 10° 一点）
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

    // 天球经线（Yaw 每 15°，Pitch 每 5° 一点）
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

    // 距离主目标的空间深度（用于把角度事件锚定在目标同一深度）
    let anchor_dist = frame
        .target_pos(frame.primary_uid)
        .map(|p| dist3(p, frame.cam_pos))
        .filter(|d| *d > 50.0)
        .unwrap_or(500.0)
        .clamp(120.0, 4000.0);

    // 彗星尾迹（世界锚定，按角速度着色）
    paint_trail_3d(
        painter,
        rect,
        seq,
        frame,
        trail_ms,
        hfov,
        anchor_dist,
    );

    // 目标体
    for &(uid, pos) in &frame.targets {
        let Some(meta) = seq.target_meta(uid) else {
            continue;
        };
        let is_primary = uid == frame.primary_uid;
        paint_target_body(painter, rect, meta, pos, frame, hfov, is_primary, now_secs);
    }

    // 射击 / 击杀事件标记（限制在尾迹窗口内，避免长期残影）
    let t_now = frame.t_ms;
    for e in &seq.events {
        let t = e.t_offset_ms as f32;
        if t > t_now || t < t_now - trail_ms.max(150.0) {
            continue;
        }
        let dir = direction_from_pitch_yaw(e.pitch_centi_deg as f32 / 100.0, e.yaw_centi_deg as f32 / 100.0);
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

    // 准星
    paint_crosshair(painter, rect.center(), 6.0, 2.0);

    // HUD：左上角目标读数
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

    // HUD：右上角场景名与采样信息（回放帧率由 `base_interval_ms` 推导）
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

    // 速度图例（左下角）
    let legend_y = rect.bottom() - 16.0;
    let mut x = rect.left() + 12.0;
    for (color, label) in [
        (TRAIL_FLICK, tr(lang, "高速拉枪", "Initial Flick")),
        (TRAIL_MICRO, tr(lang, "微调纠偏", "Micro-correction")),
        (TRAIL_TRACK, tr(lang, "稳定跟枪", "Tracking / Hold")),
    ] {
        painter.circle_filled(Pos2::new(x + 3.0, legend_y), 3.0, color);
        let galley = painter.layout_no_wrap(
            label.to_string(),
            FontId::proportional(9.5),
            palette::TEXT_MUTED,
        );
        painter.galley(Pos2::new(x + 10.0, legend_y - 6.0), galley.clone(), palette::TEXT_MUTED);
        x += 10.0 + galley.size().x + 12.0;
    }
}

/// 3D 尾迹：在尾迹窗口内按 8 ms 重采样，把视线方向锚定在主目标深度处再投影。
fn paint_trail_3d(
    painter: &egui::Painter,
    rect: Rect,
    seq: &ReplaySequence,
    frame: &InterpolatedFrame,
    trail_ms: f32,
    hfov: f32,
    anchor_dist: f32,
) {
    let start = (frame.t_ms - trail_ms).max(0.0);
    let step = 8.0_f32;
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
            let width = 1.0 + 2.4 * recency;
            let color = speed_color(speed).linear_multiply(0.25 + 0.75 * recency);
            painter.line_segment([a, b], Stroke::new(width, color));
        }
        prev = screen.map(|p| (p, sample));
        t += step;
    }
}

/// 绘制单个目标体（球 / 胶囊 / 盒），主目标附带呼吸环。
#[allow(clippy::too_many_arguments)]
fn paint_target_body(
    painter: &egui::Painter,
    rect: Rect,
    meta: &ReplayTargetMeta,
    pos: [f32; 3],
    frame: &InterpolatedFrame,
    hfov: f32,
    is_primary: bool,
    now_secs: f64,
) {
    let project = |p: [f32; 3]| {
        project_world_to_screen(p, frame.cam_pos, frame.pitch_deg, frame.yaw_deg, hfov, rect)
    };
    let (half_w, half_h) = collider_half_extent_cm(meta);

    match meta.collider_kind {
        replay_collider_kind::CAPSULE => {
            // 胶囊：上下两个半球心 + 侧壁，屏幕空间用圆角矩形近似 + 两个半圆帽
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
                let rounding = Rounding::same(r_top.min(r_bot).min(body.height() * 0.5).max(1.0));
                painter.rect_filled(body, rounding, TARGET_FILL);
                painter.circle_filled(p_top, r_top, TARGET_FILL);
                painter.circle_filled(p_bot, r_bot, TARGET_FILL);
                painter.circle_stroke(p_top, r_top, Stroke::new(1.2, TARGET_STROKE));
                painter.circle_stroke(p_bot, r_bot, Stroke::new(1.2, TARGET_STROKE));
            }
            if is_primary {
                let pulse = 3.0 + 2.0 * ((now_secs as f32) * 3.0).sin();
                if let Some(p) = project(pos) {
                    painter.circle_stroke(
                        p.0,
                        (half_w.max(half_h) / p.1) * p.2 + pulse,
                        Stroke::new(1.2, palette::ORANGE),
                    );
                }
            }
        }
        replay_collider_kind::BOX => {
            // 盒体：投影 8 个角点，绘制 12 条棱 + 凸包半透明填充
            let mut corners = [Pos2::ZERO; 8];
            let mut ok = true;
            for (i, sx) in [-half_w, half_w].iter().enumerate() {
                for (j, sy) in [-half_w, half_w].iter().enumerate() {
                    for (k, sz) in [-half_h, half_h].iter().enumerate() {
                        let idx = i | (j << 1) | (k << 2);
                        match project([pos[0] + sx, pos[1] + sy, pos[2] + sz]) {
                            Some((p, depth, _)) => {
                                if depth <= 10.0 {
                                    ok = false;
                                }
                                corners[idx] = p;
                            }
                            None => {
                                ok = false;
                            }
                        }
                    }
                }
            }
            if !ok {
                return;
            }
            let hull = convex_hull(corners.to_vec());
            if hull.len() >= 3 {
                painter.add(egui::Shape::convex_polygon(
                    hull,
                    TARGET_FILL,
                    Stroke::new(1.0, TARGET_STROKE.linear_multiply(0.7)),
                ));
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
                painter.line_segment(
                    [corners[a], corners[b]],
                    Stroke::new(1.0, TARGET_STROKE.linear_multiply(0.8)),
                );
            }
            if is_primary {
                let center = Pos2::new(
                    corners.iter().map(|p| p.x).sum::<f32>() / 8.0,
                    corners.iter().map(|p| p.y).sum::<f32>() / 8.0,
                );
                let pulse = 3.0 + 2.0 * ((now_secs as f32) * 3.0).sin();
                let radius = corners
                    .iter()
                    .map(|p| (*p - center).length())
                    .fold(0.0_f32, f32::max);
                painter.circle_stroke(
                    center,
                    radius + pulse,
                    Stroke::new(1.2, palette::ORANGE),
                );
            }
        }
        _ => {
            // 球体（含缺省分支）
            let Some((c, depth, focal)) = project(pos) else {
                return;
            };
            let r_px = (half_w / depth) * focal;
            if r_px < 0.6 {
                return;
            }
            painter.circle_filled(c, r_px, TARGET_FILL);
            painter.circle_stroke(c, r_px, Stroke::new(1.2, TARGET_STROKE));
            // 左上高光，模拟受光面
            painter.circle_filled(
                Pos2::new(c.x - r_px * 0.34, c.y - r_px * 0.36),
                (r_px * 0.34).max(0.8),
                Color32::from_rgba_unmultiplied(255, 255, 255, 28),
            );
            if is_primary {
                let pulse = 3.0 + 2.0 * ((now_secs as f32) * 3.0).sin();
                painter.circle_stroke(c, r_px + pulse, Stroke::new(1.2, palette::ORANGE));
            }
        }
    }
}

// ============================================================================
// 2D 靶面微距
// ============================================================================

fn paint_target_plane(
    painter: &egui::Painter,
    rect: Rect,
    seq: &ReplaySequence,
    frame: &InterpolatedFrame,
    trail_ms: f32,
    lang: UiLang,
) {
    painter.rect_filled(rect, 0.0, Color32::from_rgb(13, 15, 19));
    let center = rect.center();

    let Some(meta) = seq.target_meta(frame.primary_uid) else {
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
    // 画布高度对应 6×radius（半径视野 3R）
    let scale = (rect.height() * 0.84) / (6.0 * half_w.max(1.0));
    let r_px = half_w * scale;
    let h_px = half_h * scale;

    // 靶面栅格（每 R 一环）与十字轴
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

    // 靶框轮廓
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

    // (du, dv) 轨迹
    let start = (frame.t_ms - trail_ms).max(0.0);
    let mut prev: Option<(Pos2, InterpolatedFrame)> = None;
    let mut t = start;
    while t <= frame.t_ms + 0.01 {
        let Some(sample) = seq.sample_at(t) else {
            break;
        };
        let Some(target_pos) = sample.target_pos(frame.primary_uid) else {
            prev = None;
            t += 8.0;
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
            painter.line_segment(
                [a, b],
                Stroke::new(
                    1.0 + 2.4 * recency,
                    speed_color(speed).linear_multiply(0.25 + 0.75 * recency),
                ),
            );
        }
        prev = screen.map(|p| (p, sample));
        t += 8.0;
    }

    // 当前准星位置
    if let Some(target_pos) = frame.target_pos(frame.primary_uid) {
        if let Some(off) = project_ray_to_target_plane(
            frame.cam_pos,
            target_pos,
            frame.pitch_deg,
            frame.yaw_deg,
        ) {
            let p = Pos2::new(center.x + off.x * scale, center.y - off.y * scale);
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

    // 事件落点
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
        paint_event_marker(painter, p, e.event_kind, (1.0 - age * 0.65).clamp(0.2, 1.0), 1.1, lang);
    }

    // 视野标注
    painter.text(
        Pos2::new(rect.right() - 12.0, rect.bottom() - 18.0),
        Align2::RIGHT_BOTTOM,
        tr(lang, "视野 6R（每环 1R）", "FOV 6R (1R per ring)"),
        FontId::proportional(10.0),
        palette::TEXT_MUTED,
    );
}

// ============================================================================
// 时间轴
// ============================================================================

fn timeline_track_rect(outer: Rect) -> Rect {
    Rect::from_min_max(
        Pos2::new(outer.left() + 8.0, outer.top() + 10.0),
        Pos2::new(outer.right() - 8.0, outer.top() + 22.0),
    )
}

impl ReplayTab {
    fn paint_timeline(
        &self,
        painter: &egui::Painter,
        outer: Rect,
        seq: &ReplaySequence,
        hovered: &mut Option<usize>,
    ) {
        let track = timeline_track_rect(outer);
        painter.rect_filled(track, 4.0, Color32::from_rgb(21, 24, 30));
        painter.rect_stroke(track, 4.0, Stroke::new(1.0, palette::BORDER));

        let frac = (self.playhead_ms / seq.duration_ms.max(1) as f32).clamp(0.0, 1.0);
        let head_x = track.left() + track.width() * frac;
        let filled = Rect::from_min_max(track.left_top(), Pos2::new(head_x, track.bottom()));
        painter.rect_filled(filled, 3.0, Color32::from_rgba_unmultiplied(20, 78, 74, 130));

        for (idx, e) in seq.events.iter().enumerate() {
            let x = track.left() + track.width() * (e.t_offset_ms as f32 / seq.duration_ms.max(1) as f32);
            match e.event_kind {
                KIND_KILL => {
                    painter.line_segment(
                        [Pos2::new(x, track.top() - 8.0), Pos2::new(x, track.top())],
                        Stroke::new(2.0, EVENT_KILL),
                    );
                    painter.add(egui::Shape::convex_polygon(
                        vec![
                            Pos2::new(x, track.top() - 11.0),
                            Pos2::new(x + 3.0, track.top() - 8.0),
                            Pos2::new(x, track.top() - 5.0),
                            Pos2::new(x - 3.0, track.top() - 8.0),
                        ],
                        EVENT_KILL,
                        Stroke::NONE,
                    ));
                }
                KIND_MISS => {
                    painter.circle_filled(Pos2::new(x, track.bottom() + 6.0), 2.6, EVENT_MISS);
                }
                _ => {
                    painter.line_segment(
                        [Pos2::new(x, track.center().y - 3.0), Pos2::new(x, track.center().y + 3.0)],
                        Stroke::new(1.0, EVENT_HIT.linear_multiply(0.75)),
                    );
                }
            }
            // 悬停判定：以当前指针位置横向最近 4px
            if let Some(pointer) = painter.ctx().pointer_hover_pos() {
                if (pointer.x - x).abs() <= 4.0 && outer.contains(pointer) {
                    *hovered = Some(idx);
                }
            }
        }

        // 播放头
        painter.line_segment(
            [Pos2::new(head_x, track.top() - 3.0), Pos2::new(head_x, track.bottom() + 3.0)],
            Stroke::new(2.0, palette::CYAN),
        );
        painter.circle_filled(Pos2::new(head_x, track.center().y), 4.5, palette::CYAN);
        painter.circle_filled(Pos2::new(head_x, track.center().y), 2.0, Color32::from_rgb(6, 8, 10));
    }
}

// ============================================================================
// 通用绘图小件
// ============================================================================

fn speed_color(speed_deg_s: f32) -> Color32 {
    if speed_deg_s >= 120.0 {
        TRAIL_FLICK
    } else if speed_deg_s >= 25.0 {
        TRAIL_MICRO
    } else {
        TRAIL_TRACK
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
            // 金色菱形随事件年龄扩散（"扩散菱形框"），到窗口末端收缩淡出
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
            .strong()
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
            ui.label(RichText::new(title).size(14.0).strong().color(accent));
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

/// Andrew monotone chain 凸包（盒体 8 角点的半透明填充用）。
fn convex_hull(mut points: Vec<Pos2>) -> Vec<Pos2> {
    if points.len() < 3 {
        return points;
    }
    points.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal).then(
        a.y.partial_cmp(&b.y).unwrap_or(std::cmp::Ordering::Equal),
    ));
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

    /// 构建最小可用会话（不依赖磁盘文件）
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
    fn test_replay_tab_jump_to_miss_rewinds_and_slows() {
        let replay = sample_replay(triple_frames());
        let seq = ReplaySequence::build(&replay);
        let mut tab = ReplayTab::new();
        tab.playhead_ms = 0.0;
        tab.speed_idx = 2;
        tab.jump_to_event(&seq, KIND_MISS, true, MISS_LEAD_MS, true);
        // 空枪在 8ms，回退 350ms 后钳制到 0
        assert_eq!(tab.playhead_ms, 0.0);
        assert_eq!(tab.speed(), 0.25);
        assert!(tab.playing);
    }

    #[test]
    fn test_replay_tab_next_miss_wraps_none_at_end() {
        let seq = ReplaySequence::build(&sample_replay(triple_frames()));
        let mut tab = ReplayTab::new();
        tab.playhead_ms = 12.0;
        // 已经越过唯一空枪 → 不应移动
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
        assert_eq!(hull.len(), 4, "内部点应被剔除");
    }

    #[test]
    fn test_speed_thresholds() {
        assert_eq!(speed_color(500.0), TRAIL_FLICK);
        assert_eq!(speed_color(60.0), TRAIL_MICRO);
        assert_eq!(speed_color(5.0), TRAIL_TRACK);
    }

    /// 切换 3D/2D 不得重置播放进度（规格书 §7 Step 3 验收项）。
    #[test]
    fn test_view_mode_switch_keeps_playhead() {
        let seq = ReplaySequence::build(&sample_replay(triple_frames()));
        let path = std::path::Path::new("unit_replay.json");
        let mut tab = ReplayTab::new();
        tab.sync_session(&seq, Some(path)); // 首次进入：复位到 0
        assert_eq!(tab.playhead_ms, 0.0);

        tab.playhead_ms = 4.0;
        tab.mode = ReplayViewMode::TargetPlane;
        tab.sync_session(&seq, Some(path)); // 同一对局再次渲染
        assert_eq!(tab.playhead_ms, 4.0, "切换视图模式不应重置播放头");

        // 换一局才应复位
        tab.sync_session(&seq, Some(std::path::Path::new("other.json")));
        assert_eq!(tab.playhead_ms, 0.0);
    }

    /// 无头渲染冒烟：3D / 2D 两种模式都不得 panic，且必须产生绘制图元。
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
        let mut req_lang = None;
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
                requested_lang: &mut req_lang,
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
}
