//! 单文件离线交互式 HTML 战报导出器（`src/gui/html_report.rs`）。
//!
//! 特点：
//! - 零外部网络请求（所有 CSS、SVG 矢量雷达图/靶面热力图与轻量化主题切换脚本均内嵌于单文件 HTML）；
//! - 写入 `<save_dir>/reports/`，**与 `sessions/` 及 `AI Coach/exported_sessions/` 彻底物理隔离**，
//!   不会污染给本地 AI Coach Agent 使用的客观遥测 JSON。

#![allow(float_literal_f32_fallback)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::collector::sensitivity::scale_display_name;
use crate::gui::i18n::{tr, UiLang};
use crate::gui::local_insights::LocalSessionInsights;
use crate::gui::storage_panel::{check_storage_dir, publish_new_export};
use crate::types::AiCoachSessionReport;

// Dynamic strings appear only in text nodes, never in script, style or event handlers.
// Even a title consisting solely of quotes must fit in the storage scanner's 4 KiB header.
fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(512));
    for (i, ch) in raw.chars().enumerate() {
        if i == 512 {
            out.push('…');
            break;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\0' => out.push('�'),
            _ => out.push(ch),
        }
    }
    out
}

struct Measurement(f64);

impl std::fmt::Display for Measurement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_finite() {
            std::fmt::Display::fmt(&self.0, f)
        } else {
            f.write_str("—")
        }
    }
}

fn measured(value: impl Into<f64>) -> Measurement {
    Measurement(value.into())
}

fn sanitize_report_filename(s: &str) -> String {
    let mut out = String::new();
    for ch in s.trim().chars().take(56) {
        if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else if ch == ' ' {
            out.push('_');
        }
    }
    if !out.chars().any(char::is_alphanumeric) {
        "SessionReport".to_string()
    } else if !crate::collector::sce_map_loader::is_valid_scenario_name(&out) {
        format!("_{out}")
    } else {
        out
    }
}

fn build_radar_svg(insights: &LocalSessionInsights, lang: UiLang) -> String {
    let cx = 150.0_f32;
    let cy = 135.0_f32;
    let r_max = 88.0_f32;
    let n = insights.dimensions.len().min(6);
    let mut svg = String::from(r#"<svg viewBox="0 0 300 270" class="radar-svg">"#);
    if n < 3 {
        let _ = write!(
            svg,
            r#"<text x="150" y="135" text-anchor="middle" fill="currentColor" font-size="12">{}</text></svg>"#,
            tr(lang, "有效分项不足三项，详见下方。", "Fewer than 3 axes. See details below.")
        );
        return svg;
    }

    for ring in [0.25_f32, 0.50, 0.75, 1.0] {
        let mut pts = String::new();
        for i in 0..n {
            let ang = -std::f32::consts::FRAC_PI_2
                + (i as f32) * std::f32::consts::TAU / (n as f32);
            let px = cx + r_max * ring * ang.cos();
            let py = cy + r_max * ring * ang.sin();
            let _ = write!(pts, "{:.1},{:.1} ", px, py);
        }
        let _ = write!(
            svg,
            r#"<polygon points="{}" fill="none" stroke="rgba(148,163,184,0.22)" stroke-width="1"/>"#,
            pts.trim_end()
        );
    }

    let mut poly_pts = String::new();
    for (i, dim) in insights.dimensions.iter().take(n).enumerate() {
        let ang = -std::f32::consts::FRAC_PI_2
            + (i as f32) * std::f32::consts::TAU / (n as f32);
        let ax = cx + r_max * ang.cos();
        let ay = cy + r_max * ang.sin();
        let _ = write!(
            svg,
            r#"<line x1="{:.1}" y1="{:.1}" x2="{:.1}" y2="{:.1}" stroke="rgba(148,163,184,0.18)" stroke-width="1"/>"#,
            cx, cy, ax, ay
        );

        let ratio = (dim.score as f32 / 100.0).clamp(0.08, 1.0);
        let px = cx + r_max * ratio * ang.cos();
        let py = cy + r_max * ratio * ang.sin();
        let _ = write!(poly_pts, "{:.1},{:.1} ", px, py);

        let lx = cx + (r_max + 22.0) * ang.cos();
        let ly = cy + (r_max + 18.0) * ang.sin();
        let anchor = if ang.cos() > 0.25 {
            "start"
        } else if ang.cos() < -0.25 {
            "end"
        } else {
            "middle"
        };
        let _ = write!(
            svg,
            r#"<text x="{:.1}" y="{:.1}" text-anchor="{}" fill="currentColor" font-size="10.5" font-weight="600">{}</text>"#,
            lx,
            ly + 3.0,
            anchor,
            escape_html(dim.name)
        );
    }

    let _ = write!(
        svg,
        r##"<polygon points="{}" fill="rgba(34,211,238,0.22)" stroke="#22d3ee" stroke-width="2.2"/>"##,
        poly_pts.trim_end()
    );
    svg.push_str("</svg>");
    svg
}

fn build_target_plane_svg(report: &AiCoachSessionReport) -> String {
    let mut svg = String::from(
        r#"<svg viewBox="0 0 260 260" class="target-svg"><rect x="0" y="0" width="260" height="260" rx="12" fill="var(--canvas-bg)" stroke="var(--border)"/>"#,
    );
    let cx = 130.0_f32;
    let cy = 130.0_f32;
    let extent = 2.2_f32;
    let scale = 112.0_f32 / extent;

    // 十字参考线
    let _ = write!(
        svg,
        r#"<line x1="18" y1="130" x2="242" y2="130" stroke="rgba(148,163,184,0.22)" stroke-dasharray="4 4"/>
<line x1="130" y1="18" x2="130" y2="242" stroke="rgba(148,163,184,0.22)" stroke-dasharray="4 4"/>"#
    );

    // 若为跟枪停留密度网格，先绘制热力格子
    if let Some(grid) = &report.accuracy_heatmap.tracking_density_grid {
        let g = grid.grid_size as usize;
        // The plot is 260 px wide. Reject oversized or malformed grids before scanning cells.
        if (1..=256).contains(&g) && grid.cells.len() == g * g
            && grid.extent_r > 0.0 && (grid.extent_r * scale * 4.0).is_finite()
        {
            let max_cell = *grid.cells.iter().max().unwrap_or(&1).max(&1) as f32;
            let cell_px = (2.0 * grid.extent_r * scale) / (g as f32);
            let origin_x = cx - grid.extent_r * scale;
            let origin_y = cy - grid.extent_r * scale;
            for r in 0..g {
                for c in 0..g {
                    let v = grid.cells[r * g + c];
                    if v == 0 {
                        continue;
                    }
                    let t = (v as f32 / max_cell).sqrt().clamp(0.08, 1.0);
                    let gx = origin_x + c as f32 * cell_px;
                    let gy = origin_y + r as f32 * cell_px;
                    let _ = write!(
                        svg,
                        r#"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" fill="rgba(34,211,238,{:.2})"/>"#,
                        gx,
                        gy,
                        cell_px.max(1.0),
                        cell_px.max(1.0),
                        t * 0.85
                    );
                }
            }
        }
    }

    // 靶半径圈 r=0.33R / 0.66R / 1.0R / 1.5R
    for (ring_r, col, width) in [
        (0.33_f32, "rgba(16,185,129,0.5)", "1"),
        (0.66_f32, "rgba(34,211,238,0.45)", "1"),
        (1.0_f32, "rgba(245,158,11,0.85)", "1.6"),
        (1.5_f32, "rgba(148,163,184,0.3)", "1"),
    ] {
        let _ = write!(
            svg,
            r#"<circle cx="130" cy="130" r="{:.1}" fill="none" stroke="{}" stroke-width="{}"/>"#,
            ring_r * scale,
            col,
            width
        );
    }

    // 绘制点击落点（最多 450 发，均匀抽稀）
    if !report.shot_events.is_empty() {
        let step = report.shot_events.len().div_ceil(450);
        for s in report.shot_events.iter().step_by(step) {
            if !s.u_norm.is_finite() || !s.v_norm.is_finite() {
                continue;
            }
            let px = (cx + s.u_norm * scale).clamp(10.0, 250.0);
            let py = (cy - s.v_norm * scale).clamp(10.0, 250.0);
            let col = if s.is_hit {
                "rgba(16,185,129,0.78)"
            } else {
                "rgba(244,63,94,0.82)"
            };
            let _ = write!(
                svg,
                r#"<circle cx="{:.1}" cy="{:.1}" r="2.3" fill="{}"/>"#,
                px, py, col
            );
        }
    }

    svg.push_str("</svg>");
    svg
}

/// 生成零外部依赖的单文件离线 HTML 战报字符串。
pub(crate) fn generate_standalone_html_report(
    report: &AiCoachSessionReport,
    insights: &LocalSessionInsights,
    lang: UiLang,
) -> String {
    let meta = &report.session_meta;
    let sum = &report.overall_summary;
    let ic = &meta.integrity_check;
    let scenario = escape_html(&meta.scenario_name);
    let timestamp = meta.timestamp_utc.chars().take(128).collect::<String>();
    let radar_svg = build_radar_svg(insights, lang);
    let target_svg = build_target_plane_svg(report);

    let sens_chip = match meta.sensitivity.as_ref() {
        Some(s) => format!(
            r#"<span class="chip cyan">{} DPI · {:.3} ({}) · {:.1} cm/360°</span>"#,
            s.dpi,
            measured(s.horizontal_sens),
            escape_html(scale_display_name(&s.sens_scale)),
            measured(s.cm_per_360)
        ),
        None => String::new(),
    };

    let mut dims_html = String::new();
    for d in insights.dimensions.iter().take(6) {
        let _ = write!(
            dims_html,
            r#"<div class="dim-card">
  <div class="dim-top"><span>{}</span><strong>{} <small>{}</small></strong></div>
  <div class="bar"><div class="bar-fill" style="width:{}%"></div></div>
  <div class="dim-meta">{}</div>
  <p>{}</p>
</div>"#,
            escape_html(d.name),
            d.score,
            escape_html(d.grade),
            d.score.min(100),
            escape_html(&d.metric_value),
            escape_html(&d.summary)
        );
    }

    let mut highlights_html = String::new();
    for h in insights.highlights.iter().take(32) {
        let _ = write!(
            highlights_html,
            r#"<div class="coach-item good"><b>{} <span class="badge">{}</span></b><p>{}</p></div>"#,
            escape_html(&h.title),
            escape_html(&h.badge),
            escape_html(&h.detail)
        );
    }

    let mut issues_html = String::new();
    for iss in insights.issues.iter().take(32) {
        let shots_str = if iss.example_shots.is_empty() {
            String::new()
        } else {
            let list: Vec<String> = iss.example_shots.iter().take(32).map(|id| format!("#{}", id)).collect();
            format!(
                "<div class=\"shot-tags\">{}: {}</div>",
                tr(lang, "典型发数", "Example shots"),
                list.join(", ")
            )
        };
        let _ = write!(
            issues_html,
            r#"<div class="coach-item warn"><b>{} <span class="badge">{}</span></b><p>{}</p>{}</div>"#,
            escape_html(&iss.title),
            escape_html(&iss.metric),
            escape_html(&iss.detail),
            shots_str
        );
    }

    let mut tension_sigs_html = String::new();
    for sig in insights.tension.signals.iter().take(32) {
        let score = if sig.score == 0 {
            "—".to_string()
        } else {
            format!("{} / 100", sig.score)
        };
        let _ = write!(
            tension_sigs_html,
            r#"<div class="sig-box"><span>{}</span><strong>{}</strong><small>{}</small></div>"#,
            escape_html(sig.name),
            score,
            escape_html(&sig.value_text)
        );
    }

    let mut seg_bars_html = String::new();
    for (idx, val) in insights.tension.segment_tension.iter().enumerate() {
        let color = if *val <= 38 {
            "#10b981"
        } else if *val <= 64 {
            "#f59e0b"
        } else {
            "#f43f5e"
        };
        let _ = write!(
            seg_bars_html,
            r#"<div class="seg-col"><div class="seg-fill" style="height:{}%;background:{}"></div><span>{}</span></div>"#,
            (*val).clamp(8, 100),
            color,
            idx + 1
        );
    }

    let mut shot_rows_html = String::new();
    for s in report.shot_events.iter().take(250) {
        let total = s.ttfm_ms + s.primary_flick_ms + s.micro_corr_ms + s.trigger_delay_ms;
        let _ = write!(
            shot_rows_html,
            r#"<tr data-hit="{}"><td>#{}</td><td>{:.2}s</td><td>{}</td><td>({:+.2}, {:+.2})</td><td>{:.2}R</td><td>{:.0} ms</td><td>{} ({:.2})</td><td>{:.3}R</td></tr>"#,
            if s.is_hit { "1" } else { "0" },
            s.shot_id,
            measured(s.t_ms / 1000.0),
            if s.is_hit { "HIT" } else { "MISS" },
            measured(s.u_norm),
            measured(s.v_norm),
            measured(s.r_norm),
            measured(total),
            escape_html(&s.landing_type),
            measured(s.landing_ratio),
            measured(s.pre_click_drift_norm)
        );
    }

    format!(
        r#"<!doctype html>
<html lang="{html_lang}" data-theme="dark">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{scen_name} · {report_title}</title>
<style>
:root {{
  --bg: #080d15; --card: #111927; --card-alt: #162234; --border: #233248;
  --ink: #f1f5f9; --muted: #94a3b8; --cyan: #22d3ee; --green: #10b981;
  --amber: #f59e0b; --red: #f43f5e; --canvas-bg: #0b121e;
}}
[data-theme="light"] {{
  --bg: #f1f5f4; --card: #ffffff; --card-alt: #f7faf9; --border: #d5e1dd;
  --ink: #0f2422; --muted: #4b6360; --cyan: #0284c7; --green: #059669;
  --amber: #d97706; --red: #e11d48; --canvas-bg: #f5faf8;
}}
* {{ box-sizing: border-box; }}
body {{ margin:0; background:var(--bg); color:var(--ink); font:14px/1.6 "Microsoft YaHei UI","Segoe UI",sans-serif; }}
main {{ width:min(1120px,calc(100% - 32px)); margin:24px auto 56px; }}
.topbar {{ display:flex; justify-content:space-between; align-items:center; flex-wrap:wrap; gap:12px; padding-bottom:16px; border-bottom:1px solid var(--border); margin-bottom:18px; }}
.chips {{ display:flex; gap:8px; flex-wrap:wrap; align-items:center; }}
.chip {{ padding:4px 10px; border-radius:999px; font-size:12px; border:1px solid var(--border); background:var(--card); }}
.chip.cyan {{ color:var(--cyan); border-color:rgba(34,211,238,.4); }}
.chip.green {{ color:var(--green); border-color:rgba(16,185,129,.4); }}
button {{ background:var(--card-alt); color:var(--ink); border:1px solid var(--border); border-radius:8px; padding:6px 12px; cursor:pointer; }}
.grid-2 {{ display:grid; grid-template-columns:1.25fr 1fr; gap:16px; margin-bottom:16px; }}
.card {{ background:var(--card); border:1px solid var(--border); border-radius:14px; padding:18px; margin-bottom:16px; }}
.score-wrap {{ display:flex; gap:20px; align-items:center; flex-wrap:wrap; }}
.score-circle {{ width:112px; height:112px; border-radius:50%; border:6px solid var(--cyan); display:flex; flex-direction:column; align-items:center; justify-content:center; }}
.score-circle strong {{ font-size:32px; line-height:1; }}
.kpis {{ display:grid; grid-template-columns:repeat(4,1fr); gap:10px; margin-top:14px; }}
.kpi {{ background:var(--card-alt); border:1px solid var(--border); border-radius:10px; padding:10px 12px; }}
.kpi small {{ display:block; color:var(--muted); font-size:11.5px; }}
.kpi strong {{ font-size:18px; }}
.dims {{ display:grid; grid-template-columns:repeat(3,1fr); gap:12px; margin-bottom:16px; }}
.dim-card {{ background:var(--card-alt); border:1px solid var(--border); border-radius:11px; padding:12px 14px; }}
.dim-top {{ display:flex; justify-content:space-between; margin-bottom:6px; }}
.bar {{ height:6px; background:var(--border); border-radius:999px; overflow:hidden; margin-bottom:6px; }}
.bar-fill {{ height:100%; background:linear-gradient(90deg,var(--cyan),var(--green)); }}
.dim-meta {{ font-size:12px; color:var(--cyan); margin-bottom:4px; }}
.dim-card p,.coach-item p {{ margin:0; font-size:12.5px; color:var(--muted); }}
.coach-cols {{ display:grid; grid-template-columns:1fr 1fr; gap:14px; }}
.coach-item {{ background:var(--card-alt); border:1px solid var(--border); border-radius:10px; padding:11px 13px; margin-bottom:8px; }}
.coach-item.good {{ border-left:3px solid var(--green); }}
.coach-item.warn {{ border-left:3px solid var(--amber); }}
.badge {{ font-size:11px; padding:1px 6px; border-radius:6px; background:rgba(34,211,238,.12); color:var(--cyan); margin-left:6px; }}
.shot-tags {{ margin-top:5px; font-size:12px; color:var(--amber); }}
.goal {{ margin-top:10px; padding:10px 14px; border-radius:10px; background:rgba(16,185,129,.12); border:1px solid rgba(16,185,129,.35); font-weight:600; }}
.sigs {{ display:grid; grid-template-columns:repeat(5,1fr); gap:8px; margin:12px 0; }}
.sig-box {{ background:var(--card-alt); border:1px solid var(--border); border-radius:9px; padding:9px; text-align:center; }}
.sig-box span,.sig-box small {{ display:block; font-size:11.5px; color:var(--muted); }}
.seg-bars {{ display:grid; grid-template-columns:repeat(10,1fr); gap:6px; height:64px; align-items:end; background:var(--card-alt); padding:10px; border-radius:10px; border:1px solid var(--border); }}
.seg-col {{ display:flex; flex-direction:column; align-items:center; justify-content:flex-end; height:100%; gap:3px; }}
.seg-fill {{ width:100%; border-radius:4px; }}
.seg-col span {{ font-size:10px; color:var(--muted); }}
.radar-svg,.target-svg {{ width:100%; max-width:310px; display:block; margin:auto; }}
table {{ width:100%; border-collapse:collapse; font-size:12.5px; }}
th,td {{ padding:7px 8px; border-bottom:1px solid var(--border); text-align:left; }}
@media(max-width:860px) {{ .grid-2,.dims,.coach-cols,.kpis,.sigs {{ grid-template-columns:1fr; }} }}
</style>
</head>
<body>
<main>
  <div class="topbar">
    <div>
      <h1 style="margin:0;font-size:24px">{scen_name}</h1>
      <div style="color:var(--muted);font-size:12.5px">{ts} · {dur:.1}s · FOV {fov:.1}° · {mode_lbl}</div>
    </div>
    <div class="chips">
      <span class="chip green">{perf_badge}</span>
      {sens_chip}
      <button id="toggle-theme">{theme_btn}</button>
    </div>
  </div>

  <div class="grid-2">
    <div class="card">
      <div class="score-wrap">
        <div class="score-circle"><strong>{overall_score}</strong><span>{overall_grade}</span></div>
        <div style="flex:1">
          <h2 style="margin:0 0 4px">{score_title}</h2>
          <div style="color:var(--muted);font-size:12.5px">{score_note}</div>
        </div>
      </div>
      <div class="kpis">
        <div class="kpi"><small>{k_score}</small><strong>{official_score:.1}</strong></div>
        <div class="kpi"><small>{k_acc}</small><strong>{acc:.1}%</strong></div>
        <div class="kpi"><small>{k_kills}</small><strong>{kills}</strong></div>
        <div class="kpi"><small>{k_ttk}</small><strong>{ttk:.0} ms</strong></div>
      </div>
    </div>
    <div class="card">{radar_svg}</div>
  </div>

  <div class="dims">{dims_html}</div>

  <div class="grid-2">
    <div class="card">
      <h3 style="margin-top:0">{coach_title}</h3>
      <div class="coach-cols">
        <div>{highlights_html}</div>
        <div>{issues_html}</div>
      </div>
      <div class="goal">{goal}</div>
    </div>
    <div class="card">
      <h3 style="margin-top:0">{target_title}</h3>
      {target_svg}
    </div>
  </div>

  <div class="card">
    <h3 style="margin-top:0">{tension_title}: {t_idx}/100 ({t_lbl})</h3>
    <p style="color:var(--muted);margin-top:4px">{t_verdict}</p>
    <div class="sigs">{tension_sigs_html}</div>
    <div class="seg-bars">{seg_bars_html}</div>
  </div>

  <div class="card">
    <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px">
      <h3 style="margin:0">{shots_title}</h3>
      <div>
        <button id="show-all">{f_all}</button>
        <button id="show-misses">{f_miss}</button>
      </div>
    </div>
    <table>
      <thead><tr><th>#</th><th>Time</th><th>Hit</th><th>(u, v)</th><th>r</th><th>TTFS</th><th>Landing</th><th>12ms Pull</th></tr></thead>
      <tbody>{shot_rows_html}</tbody>
    </table>
  </div>
</main>
<script>
document.getElementById('toggle-theme').addEventListener('click', () => {{
  const root = document.documentElement;
  root.dataset.theme = root.dataset.theme === 'dark' ? 'light' : 'dark';
}});
document.getElementById('show-all').addEventListener('click', () => filterShots('all'));
document.getElementById('show-misses').addEventListener('click', () => filterShots('0'));
function filterShots(mode) {{
  document.querySelectorAll('tbody tr').forEach(tr => {{
    tr.style.display = (mode === 'all' || tr.dataset.hit === mode) ? '' : 'none';
  }});
}}
</script>
</body>
</html>"#,
        html_lang = if lang == UiLang::Zh { "zh-CN" } else { "en" },
        report_title = tr(lang, "3D 遥测战报", "3D Telemetry Report"),
        scen_name = scenario,
        ts = escape_html(&crate::gui::data::format_timestamp_short(&timestamp)),
        dur = measured(meta.duration_sec),
        fov = measured(meta.fov_horizontal),
        mode_lbl = escape_html(&insights.mode_label),
        perf_badge = if ic.perf_file_matched {
            tr(lang, "官方 .perf 对齐", "Official .perf Aligned")
        } else {
            tr(lang, "仅遥测窗口", "Telemetry Only")
        },
        sens_chip = sens_chip,
        theme_btn = tr(lang, "切换明暗主题", "Toggle Theme"),
        overall_score = insights.overall_score,
        overall_grade = escape_html(insights.overall_grade),
        score_title = format_args!(
            "{} · {}/6",
            tr(lang, "综合表现 · 有效分项", "Summary · Measured Axes"),
            insights.dimensions.len().min(6)
        ),
        score_note = tr(
            lang,
            "提示：该评分仅用于便携离线战报展示，导出给本地 AI Agent 的 JSON 不含主观评分。",
            "Note: Scores appear in this standalone HTML report only; AI Coach JSON remains purely objective."
        ),
        k_score = tr(lang, "官方分数", "Official Score"),
        official_score = measured(ic.official_score),
        k_acc = tr(lang, "命中率", "Accuracy"),
        acc = measured(sum.accuracy_pct),
        k_kills = tr(lang, "击杀数", "Kills"),
        kills = sum.kills_total,
        k_ttk = tr(lang, "平均 TTK", "Avg TTK"),
        ttk = measured(sum.avg_ttk_ms),
        radar_svg = radar_svg,
        dims_html = dims_html,
        coach_title = tr(lang, "即时诊断速览", "Instant Takeaways"),
        highlights_html = highlights_html,
        issues_html = issues_html,
        goal = escape_html(&insights.next_session_goal),
        target_title = tr(lang, "3D 靶面落点 / 密度图 (R=1.0)", "3D Target Plane (R=1.0)"),
        target_svg = target_svg,
        tension_title = tr(lang, "动作平稳度与用力自查", "Motion Stability & Tension Self-Check"),
        t_idx = insights.tension.index,
        t_lbl = escape_html(insights.tension.label),
        t_verdict = escape_html(&insights.tension.verdict),
        tension_sigs_html = tension_sigs_html,
        seg_bars_html = seg_bars_html,
        shots_title = tr(lang, "逐发明细（前 250 发）", "Shot Events (Top 250)"),
        f_all = tr(lang, "全部", "All"),
        f_miss = tr(lang, "只看脱靶", "Misses Only"),
        shot_rows_html = shot_rows_html,
    )
}

/// 将单文件离线 HTML 战报写入 `<save_dir>/reports/`（与 `AI Coach/` 目录彻底隔离）。
pub(crate) fn export_html_report_to_dir(
    save_dir: &Path,
    report: &AiCoachSessionReport,
    insights: &LocalSessionInsights,
    lang: UiLang,
) -> Result<PathBuf, String> {
    let reports_dir = save_dir.join("reports");
    check_storage_dir(save_dir)?;
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let stem = sanitize_report_filename(&report.session_meta.scenario_name);
    let html = generate_standalone_html_report(report, insights, lang);
    publish_new_export(
        &reports_dir,
        |i| {
            if i == 0 {
                format!("{stem}_{epoch}.html")
            } else {
                format!("{stem}_{i}_{epoch}.html")
            }
        },
        html.as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::local_insights::compute_local_session_insights;
    use crate::types::SessionMeta;

    #[test]
    fn w7_k2_untrusted_labels_never_reach_script_or_attributes() {
        let mut report = AiCoachSessionReport::default();
        let mut insights = compute_local_session_insights(&report, None, "palm", UiLang::En);
        let original = generate_standalone_html_report(&report, &insights, UiLang::En);
        let script = original.split_once("<script>").unwrap().1;
        let payload = "</title></script><svg onload=\"x\">'&\0\u{2028}\u{2029}🎯";
        report.session_meta.scenario_name = payload.into();
        report.session_meta.timestamp_utc = payload.into();
        report.shot_events.push(crate::types::ShotEventRecord {
            landing_type: payload.into(),
            ..Default::default()
        });
        insights.mode_label = payload.into();
        insights.next_session_goal = format!(r"C:\notes\{payload}");
        insights.tension.verdict = payload.into();
        let html = generate_standalone_html_report(&report, &insights, UiLang::En);
        assert_eq!(html.matches("<script>").count(), 1);
        assert_eq!(html.matches("</script>").count(), 1);
        assert_eq!(html.split_once("<script>").unwrap().1, script);
        assert!(!html.contains("<svg onload"));
        assert!(!html.contains('\0'));
        assert!(
            html.matches("&lt;svg onload=&quot;x&quot;&gt;&#39;&amp;�")
                .count()
                >= 6
        );
    }

    #[test]
    fn w7_k2_utf8_escape_mutations_keep_markup_static() {
        let mut seed = 0x7234_2ac1u32;
        let mut r = AiCoachSessionReport::default();
        let i = compute_local_session_insights(&r, None, "palm", UiLang::En);
        let tags = |s: String| s.matches('<').count();
        let baseline = tags(generate_standalone_html_report(&r, &i, UiLang::En));
        for n in 0..256 {
            let mut input = String::new();
            for _ in 0..n {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                input.push(char::from_u32(seed % 0x110000).unwrap_or('�'));
                input.push(['<', '>', '\'', '"', '&', '\0', '`', '\\'][(seed >> 29) as usize]);
            }
            assert!(!escape_html(&input).contains(['<', '>', '"', '\'', '\0']));
            r.session_meta.scenario_name = input;
            assert_eq!(
                tags(generate_standalone_html_report(&r, &i, UiLang::En)),
                baseline
            );
        }
    }

    #[test]
    fn w7_k2_invalid_measurements_and_extreme_grids() {
        use crate::types::{ShotEventRecord, TrackingHeatmapGrid};
        let mut r = AiCoachSessionReport::default();
        let i = compute_local_session_insights(&r, None, "palm", UiLang::Zh);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            r.session_meta.duration_sec = f64::from(bad);
            r.session_meta.fov_horizontal = bad;
            r.overall_summary.accuracy_pct = bad;
            r.shot_events = vec![ShotEventRecord {
                t_ms: f64::from(bad),
                u_norm: bad,
                v_norm: bad,
                landing_ratio: bad,
                ttfm_ms: f32::MAX,
                primary_flick_ms: f32::MAX,
                ..Default::default()
            }];
            for (size, extent) in [(1, bad), (1, f32::MAX), (u16::MAX, 2.5), (0, 0.0)] {
                r.accuracy_heatmap.tracking_density_grid = Some(TrackingHeatmapGrid {
                    grid_size: size,
                    extent_r: extent,
                    cells: vec![1],
                    ..Default::default()
                });
                let html = generate_standalone_html_report(&r, &i, UiLang::Zh);
                assert!(html.contains("(—, —)"));
                assert!(!html.contains("NaN") && !html.contains("inf"));
                assert!(!html.contains("r=\"2.3\""));
            }
        }
    }

    #[test]
    fn w7_k2_large_html_is_bounded_and_classified_after_collisions() {
        let tmp = crate::temp_util::StagingTempDir::with_prefix("reports-").unwrap();
        let mut r = AiCoachSessionReport::default();
        let i = compute_local_session_insights(&r, None, "palm", UiLang::Zh);
        r.session_meta.scenario_name = "\"".repeat(1_000_000);
        r.shot_events = vec![Default::default(); 20_000];
        let export = || export_html_report_to_dir(tmp.path(), &r, &i, UiLang::Zh).unwrap();
        let first = export();
        assert_ne!(first, export());
        let html = std::fs::read_to_string(first).unwrap();
        assert!(html.len() < 200_000);
        assert_eq!(html.matches("<tr data-hit=").count(), 250);
        assert!(html.matches("r=\"2.3\"").count() <= 450);
        let inventory = crate::gui::storage_panel::scan_storage_inventory(tmp.path(), &[]);
        assert_eq!(inventory.files.len(), 2);
        assert!(inventory
            .files
            .iter()
            .all(|f| f.category == crate::gui::storage_panel::StorageCategory::HtmlReports));
    }

    #[test]
    fn w7_k2_filename_mutations_are_bounded_components() {
        for name in [
            "CON", "Nul", "COM1", "Lpt²", "....", "C:\\..\\", "a / b", "测试",
        ] {
            for suffix in ["", " .", "/..", "\0", "'<>"] {
                let stem = sanitize_report_filename(&format!("{name}{suffix}"));
                assert!(crate::collector::sce_map_loader::is_valid_scenario_name(
                    &stem
                ));
            }
        }
        assert!(sanitize_report_filename(&"训练".repeat(100_000)).len() <= 168);
    }

    #[test]
    fn radar_requires_three_measured_axes() {
        let mut rep = AiCoachSessionReport {
            is_beam_tracking_session: true,
            ..Default::default()
        };
        rep.session_meta.integrity_check.telemetry_shots_fired = 50;
        rep.tracking_analysis.applicable = true;
        rep.tracking_analysis.time_on_target_pct = 100.0;
        rep.tracking_analysis.steady_state_rmse_deg = 0.5;
        for lang in [UiLang::Zh, UiLang::En] {
            for (gain, axes) in [(0.0, 2), (1.0, 3)] {
                rep.tracking_analysis.velocity_gain_mean = gain;
                let ins = compute_local_session_insights(&rep, None, "palm", lang);
                let html = generate_standalone_html_report(&rep, &ins, lang);
                assert!(html.contains(&format!("{axes}/6")));
                assert_eq!(html.matches(r#"class="dim-card""#).count(), axes);
                assert_eq!(build_radar_svg(&ins, lang).contains("<polygon"), axes >= 3);
            }
        }
    }

    #[test]
    fn test_generate_standalone_html_report_structure_and_escaping() {
        let rep = AiCoachSessionReport {
            session_meta: SessionMeta {
                scenario_name: "1wall <script>alert(1)</script>".to_string(),
                duration_sec: 60.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let ins = compute_local_session_insights(&rep, None, "relaxed_claw", UiLang::Zh);
        let html = generate_standalone_html_report(&rep, &ins, UiLang::Zh);
        assert!(html.contains("<!doctype html>"));
        assert!(html.contains("<svg viewBox=\"0 0 300 270\""));
        assert!(html.contains("<svg viewBox=\"0 0 260 260\""));
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    }
}
