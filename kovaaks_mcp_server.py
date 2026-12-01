"""KovaaK's Telemetry 本地 MCP Server（`kovaaks_mcp_server.py`）。

基于官方 `mcp` Python SDK（FastMCP）暴露两个只读工具，供本地 Agent 直接消费
`exported_sessions/` 与 `output/sessions/` 的 Route 3 遥测以及仓库源码：

1. `read_telemetry_data(path, include_shot_events=False, max_shot_events=20)`
   —— 解析单份 Route 3 JSON，返回场景预算/正式时长、官方对账、靶面几何
   （碰撞体三态 + 纵横比 + 自愈值）、跟靶八方向最弱扇区、2D 停留密度峰值格、
   回放侧车摘要与逐发事件抽样。只做结构化摘要，不返回应用内评分。
2. `read_project_source(path, start_line=1, end_line=None)`
   —— 在仓库根目录内安全读取文本源码/文档的指定行区间，自动拒绝越界路径与二进制文件。

安全边界：所有路径必须解析到 `KOVAAKS_PROJECT_ROOT`（默认本文件所在目录）之内；
只读，不写文件、不执行任何外部进程。

运行方式（stdio，供 Claude Desktop / Cursor / Antigravity 等 MCP 客户端；官方 `mcp` 要求 Python ≥ 3.10，
请先准备一个 Python 3.10+ 环境并 `pip install mcp`）：

    <你的 Python 3.10+ 解释器路径> kovaaks_mcp_server.py

调试自检（不依赖 MCP 客户端；纯函数在 Python 3.8 下同样可用）：

    py -c "import kovaaks_mcp_server as s; print(s.read_project_source('NOW.md'))"
"""

from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

# ---------------------------------------------------------------------------
# 常量与基础路径
# ---------------------------------------------------------------------------

#: 单次读取的最大文本字节数（防止误读 target/ 下的巨大二进制或日志）
MAX_SOURCE_BYTES = 2 * 1024 * 1024
#: 单次返回的最大行数（超出时标记 truncated，由调用方继续分段读取）
MAX_SOURCE_LINES = 4000
#: 二进制探测：前 4KB 内出现 NUL 字节即视为非文本
BINARY_SNIFF_BYTES = 4096

COLLIDER_KIND_LABELS: Dict[int, str] = {
    0: "Sphere（球体）",
    1: "Capsule（胶囊柱体）",
    2: "Box（盒体）",
}


def project_root() -> Path:
    """返回项目根目录：优先环境变量 `KOVAAKS_PROJECT_ROOT`，否则使用本文件所在目录。"""
    env = os.environ.get("KOVAAKS_PROJECT_ROOT", "").strip()
    if env:
        return Path(env).expanduser().resolve()
    return Path(__file__).resolve().parent


def _resolve_inside_project(user_path: str) -> Tuple[Optional[Path], Optional[str]]:
    """把用户传入路径解析为项目根目录内的绝对路径。

    返回 `(resolved_path, error)`；越界/不存在/非法时 `resolved_path` 为 None。
    """
    if not isinstance(user_path, str) or not user_path.strip():
        return None, "path 不能为空"

    root = project_root()
    raw = Path(user_path.strip().replace("\\", "/"))
    candidate = raw if raw.is_absolute() else (root / raw)
    try:
        resolved = candidate.expanduser().resolve()
    except OSError as exc:  # pragma: no cover - Windows 路径异常兜底
        return None, f"路径无法解析: {exc}"

    if resolved != root and root not in resolved.parents:
        return None, f"路径越界：{resolved} 不在项目根目录 {root} 内"
    if not resolved.exists():
        return None, f"文件不存在：{resolved}"
    if not resolved.is_file():
        return None, f"不是普通文件：{resolved}"
    return resolved, None


def _is_binary(path: Path) -> bool:
    try:
        chunk = path.read_bytes()[:BINARY_SNIFF_BYTES]
    except OSError:
        return True
    return b"\x00" in chunk


def _error(message: str) -> Dict[str, Any]:
    return {"status": "error", "error": message}


def _num(value: Any, digits: int = 4) -> Optional[float]:
    """把 JSON 里的数值安全转成 float（None/字符串/NaN 均返回 None）。"""
    try:
        out = float(value)
    except (TypeError, ValueError):
        return None
    if out != out:  # NaN
        return None
    return round(out, digits)


def _fmt_metric(value: Any, digits: int = 2) -> Optional[float]:
    return _num(value, digits)


# ---------------------------------------------------------------------------
# 工具 1：源码 / 文档读取
# ---------------------------------------------------------------------------


def read_project_source(
    path: str,
    start_line: int = 1,
    end_line: Optional[int] = None,
) -> Dict[str, Any]:
    """读取项目内文本文件（源码 / Markdown / JSON / 脚本）的指定行区间。

    Args:
        path: 相对项目根目录的路径（也接受根目录内的绝对路径），如 `NOW.md`、
            `src/exporter/ai_coach_schema.rs`。
        start_line: 起始行号（1-based，包含）。
        end_line: 结束行号（1-based，包含；`None` 表示读到文件末尾或行数上限）。
    """
    resolved, err = _resolve_inside_project(path)
    if err:
        out = _error(err)
        out["project_root"] = str(project_root())
        return out
    assert resolved is not None

    if _is_binary(resolved):
        return {"status": "error", "error": f"二进制文件不支持读取：{resolved}", "resolved_path": str(resolved)}

    try:
        size = resolved.stat().st_size
        if size > MAX_SOURCE_BYTES:
            return {
                "status": "error",
                "error": f"文件过大（{size} B > {MAX_SOURCE_BYTES} B），请改用指定行区间或分段工具",
                "resolved_path": str(resolved),
            }
        text = resolved.read_text(encoding="utf-8", errors="replace")
    except OSError as exc:
        return {"status": "error", "error": f"读取失败：{exc}", "resolved_path": str(resolved)}

    all_lines = text.splitlines()
    total_lines = len(all_lines)

    try:
        start = max(1, int(start_line))
    except (TypeError, ValueError):
        return {"status": "error", "error": "start_line 必须是整数"}
    if end_line is None:
        end = total_lines
    else:
        try:
            end = min(total_lines, max(start, int(end_line)))
        except (TypeError, ValueError):
            return {"status": "error", "error": "end_line 必须是整数或 null"}

    if total_lines == 0:
        return {
            "status": "ok",
            "resolved_path": str(resolved),
            "relative_path": str(resolved.relative_to(project_root())).replace("\\", "/"),
            "total_lines": 0,
            "start_line": start,
            "end_line": 0,
            "truncated": False,
            "content": "",
        }

    # 行区间上限保护：先裁剪到 MAX_SOURCE_LINES
    truncated = False
    if end - start + 1 > MAX_SOURCE_LINES:
        end = start + MAX_SOURCE_LINES - 1
        truncated = True

    selected = all_lines[start - 1 : end]
    return {
        "status": "ok",
        "resolved_path": str(resolved),
        "relative_path": str(resolved.relative_to(project_root())).replace("\\", "/"),
        "total_lines": total_lines,
        "start_line": start,
        "end_line": start + len(selected) - 1 if selected else start,
        "truncated": truncated,
        "content": "\n".join(selected),
    }


# ---------------------------------------------------------------------------
# 工具 2：遥测 JSON 解析
# ---------------------------------------------------------------------------


def _load_json(path: Path) -> Any:
    with path.open("r", encoding="utf-8", errors="replace") as fh:
        return json.load(fh)


def _grid_peak_summary(grid: Any) -> Optional[Dict[str, Any]]:
    """把 `tracking_density_grid` 压缩为峰值格摘要（不返回 576 个原始计数）。"""
    if not isinstance(grid, dict):
        return None
    cells = grid.get("cells")
    if not isinstance(cells, list) or not cells:
        return None
    try:
        grid_size = int(grid.get("grid_size") or 0)
        extent_r = float(grid.get("extent_r") or 0.0)
    except (TypeError, ValueError):
        return None
    if grid_size <= 0 or len(cells) < grid_size * grid_size:
        return None

    peak_idx = max(range(grid_size * grid_size), key=lambda i: int(cells[i] or 0))
    row, col = divmod(peak_idx, grid_size)
    peak_u = (col + 0.5) / grid_size * 2.0 * extent_r - extent_r
    peak_v = extent_r - (row + 0.5) / grid_size * 2.0 * extent_r
    total = sum(int(v or 0) for v in cells)
    peak_count = int(cells[peak_idx] or 0)
    return {
        "grid_size": grid_size,
        "extent_r": round(extent_r, 2),
        "total_samples": int(grid.get("total_samples") or 0),
        "in_bounds_samples": int(grid.get("in_bounds_samples") or 0),
        "peak_cell": {"row": row, "col": col, "u_r": round(peak_u, 2), "v_r": round(peak_v, 2)},
        "peak_count": peak_count,
        "peak_share_pct": round(100.0 * peak_count / total, 2) if total > 0 else 0.0,
    }


def _directional_8way_summary(directional: Any, min_frames: int = 20) -> Optional[Dict[str, Any]]:
    """汇总跟枪八方向最弱/最强扇区（过滤样本不足的扇区）。"""
    if not isinstance(directional, dict):
        return None
    valid: List[Tuple[str, Dict[str, Any]]] = [
        (name, stat)
        for name, stat in directional.items()
        if isinstance(stat, dict) and int(stat.get("sample_frames") or 0) >= min_frames
    ]
    if not valid:
        return None
    weakest = min(valid, key=lambda kv: float(kv[1].get("time_on_target_pct") or 100.0))
    strongest = max(valid, key=lambda kv: float(kv[1].get("time_on_target_pct") or 0.0))

    def _one(item: Tuple[str, Dict[str, Any]]) -> Dict[str, Any]:
        name, stat = item
        return {
            "sector": name,
            "sample_frames": int(stat.get("sample_frames") or 0),
            "time_on_target_pct": _fmt_metric(stat.get("time_on_target_pct")),
            "velocity_gain_mean": _fmt_metric(stat.get("velocity_gain_mean")),
            "rmse_deg": _fmt_metric(stat.get("rmse_deg")),
        }

    return {"weakest": _one(weakest), "strongest": _one(strongest)}


def _replay_summary(report_path: Path, replay_name: Any) -> Optional[Dict[str, Any]]:
    """读取回放侧车摘要：文件名、体积、覆盖时长、目标几何条目数、是否截断。"""
    if not isinstance(replay_name, str) or not replay_name.strip():
        return None
    sidecar = report_path.parent / replay_name
    summary: Dict[str, Any] = {"file": replay_name, "exists": sidecar.is_file()}
    if not sidecar.is_file():
        return summary
    try:
        summary["size_kb"] = round(sidecar.stat().st_size / 1024.0, 1)
        data = _load_json(sidecar)
        if isinstance(data, dict):
            summary["replay_version"] = data.get("replay_version")
            summary["duration_ms"] = data.get("duration_ms")
            summary["base_interval_ms"] = data.get("base_interval_ms")
            summary["frame_count"] = len(data.get("frames") or [])
            summary["event_count"] = len(data.get("events") or [])
            catalog = data.get("target_catalog") or []
            summary["target_catalog_size"] = len(catalog) if isinstance(catalog, list) else 0
            summary["is_truncated_window"] = bool(data.get("is_truncated_window"))
    except (OSError, ValueError):
        summary["parse_error"] = True
    return summary


def _geometry_summary(heatmap: Dict[str, Any]) -> Dict[str, Any]:
    """主目标几何：碰撞体三态 + 纵横比 + 旧存档胶囊自愈值。"""
    try:
        kind = int(heatmap.get("primary_collider_kind") or 0)
    except (TypeError, ValueError):
        kind = 0
    try:
        aspect = float(heatmap.get("primary_target_aspect") or 0.0)
    except (TypeError, ValueError):
        aspect = 0.0

    # 与 src/exporter/ai_coach_schema.rs 的 apply_geometry_fallback 保持同一口径：
    # 胶囊体 aspect < 1.0 属旧存档未自愈，UI/简报按 1.0 + aspect 修正。
    healed = aspect
    if kind == 1 and 0.01 < aspect < 1.0:
        healed = min(1.0 + aspect, 5.0)

    return {
        "collider_kind": kind,
        "collider_kind_label": COLLIDER_KIND_LABELS.get(kind, "Unknown（未知）"),
        "aspect": round(aspect, 3),
        "aspect_effective": round(healed, 3),
        "legacy_capsule_healed": bool(kind == 1 and 0.01 < aspect < 1.0),
    }


def read_telemetry_data(
    path: str,
    include_shot_events: bool = False,
    max_shot_events: int = 20,
) -> Dict[str, Any]:
    """解析单份 Route 3 遥测 JSON，返回可直接用于教练诊断的结构化摘要。

    Args:
        path: 相对项目根目录的 JSON 路径，如
            `output/sessions/2026-11-30/Air_Pure_Easier_No_UFO_1796001440.json`。
        include_shot_events: 是否附带逐发事件抽样（默认 False，避免上下文膨胀）。
        max_shot_events: 逐发事件抽样上限（1–200）。
    """
    resolved, err = _resolve_inside_project(path)
    if err:
        out = _error(err)
        out["project_root"] = str(project_root())
        return out
    assert resolved is not None

    if resolved.suffix.lower() != ".json":
        return {"status": "error", "error": "遥测输入必须是 .json 文件", "resolved_path": str(resolved)}

    try:
        data = _load_json(resolved)
    except OSError as exc:
        return {"status": "error", "error": f"读取失败：{exc}", "resolved_path": str(resolved)}
    except ValueError as exc:
        return {"status": "error", "error": f"JSON 解析失败：{exc}", "resolved_path": str(resolved)}

    if not isinstance(data, dict):
        return {"status": "error", "error": "顶层不是 JSON 对象，非 Route 3 报告", "resolved_path": str(resolved)}

    # 支持直接传入 `*.replay.json` 侧车文件返回结构化侧车摘要
    if "replay_version" in data and "frames" in data and "session_meta" not in data:
        catalog = data.get("target_catalog") or []
        return {
            "status": "ok",
            "file_kind": "replay_sidecar",
            "resolved_path": str(resolved),
            "relative_path": str(resolved.relative_to(project_root())).replace("\\", "/"),
            "replay_version": data.get("replay_version"),
            "scenario_name": data.get("scenario_name"),
            "session_start_utc_ms": data.get("session_start_utc_ms"),
            "duration_ms": data.get("duration_ms"),
            "base_interval_ms": data.get("base_interval_ms"),
            "frame_count": len(data.get("frames") or []),
            "event_count": len(data.get("events") or []),
            "target_catalog_size": len(catalog) if isinstance(catalog, list) else 0,
            "map_box_count": len(data.get("map_boxes") or []),
            "is_truncated_window": bool(data.get("is_truncated_window")),
        }

    meta = data.get("session_meta") or {}
    if not isinstance(meta, dict):
        meta = {}
    heatmap = data.get("accuracy_heatmap") or {}
    if not isinstance(heatmap, dict):
        heatmap = {}
    tracking = data.get("tracking_analysis") or {}
    if not isinstance(tracking, dict):
        tracking = {}
    integrity = meta.get("integrity_check") or {}
    if not isinstance(integrity, dict):
        integrity = {}
    overall = data.get("overall_summary") or {}
    if not isinstance(overall, dict):
        overall = {}
    flick = data.get("flick_kinetics") or {}
    if not isinstance(flick, dict):
        flick = {}
    landing = flick.get("initial_landing_classification_pct") or {}
    if not isinstance(landing, dict):
        landing = {}
    funnel = data.get("reaction_time_funnel_ms") or {}
    if not isinstance(funnel, dict):
        funnel = {}
    smoothness = data.get("smoothness_and_mechanics") or {}
    if not isinstance(smoothness, dict):
        smoothness = {}
    click_dist = smoothness.get("click_disturbance") or {}
    if not isinstance(click_dist, dict):
        click_dist = {}
    switching = data.get("target_switching") or {}
    if not isinstance(switching, dict):
        switching = {}

    geometry = _geometry_summary(heatmap)
    warnings: List[str] = []
    if geometry["collider_kind"] not in (0, 1, 2):
        warnings.append(f"未知 primary_collider_kind={geometry['collider_kind']}，按 Sphere 处理")
    if geometry["legacy_capsule_healed"]:
        warnings.append("旧存档胶囊纵横比 < 1.0，已按 1.0 + aspect 自愈，建议重新导出")
    if data.get("replay_file") is None:
        warnings.append("无回放侧车（replay_file 缺失）")

    shot_events = data.get("shot_events") or []
    if not isinstance(shot_events, list):
        shot_events = []
    sampled_shots: Optional[List[Dict[str, Any]]] = None
    if include_shot_events and shot_events:
        limit = max(1, min(int(max_shot_events or 20), 200))
        sampled_shots = [s for s in shot_events[:limit] if isinstance(s, dict)]

    result: Dict[str, Any] = {
        "status": "ok",
        "resolved_path": str(resolved),
        "relative_path": str(resolved.relative_to(project_root())).replace("\\", "/"),
        "schema_version": data.get("schema_version"),
        "scenario_name": meta.get("scenario_name"),
        "timestamp_utc": meta.get("timestamp_utc"),
        "duration_sec": _num(meta.get("duration_sec"), 2),
        "scenario_budget_sec": _num(meta.get("scenario_budget_sec"), 2),
        "sampling_rate_hz": _num(meta.get("sampling_rate_hz"), 2),
        "raw_input_rate_hz": _num(meta.get("raw_input_rate_hz"), 2),
        "fov_horizontal": _num(meta.get("fov_horizontal"), 1),
        "is_beam_tracking_session": bool(data.get("is_beam_tracking_session")),
        "integrity_check": {
            "incomplete_frame_data": bool(integrity.get("incomplete_frame_data")),
            "perf_file_matched": bool(integrity.get("perf_file_matched")),
            "official_shots_hit": integrity.get("official_shots_hit"),
            "official_shots_fired": integrity.get("official_shots_fired"),
            "telemetry_shots_hit": integrity.get("telemetry_shots_hit"),
            "telemetry_shots_fired": integrity.get("telemetry_shots_fired"),
            "official_score": _num(integrity.get("official_score"), 2),
            "opening_baseline_compensated_fired": int(
                integrity.get("opening_baseline_compensated_fired") or 0
            ),
            "opening_baseline_compensated_hit": int(
                integrity.get("opening_baseline_compensated_hit") or 0
            ),
        },
        "overall_summary": {
            "accuracy_pct": _fmt_metric(overall.get("accuracy_pct")),
            "kills_total": overall.get("kills_total"),
            "avg_ttk_ms": _fmt_metric(overall.get("avg_ttk_ms")),
            "median_ttk_ms": _fmt_metric(overall.get("median_ttk_ms")),
            "p90_ttk_ms": _fmt_metric(overall.get("p90_ttk_ms")),
        },
        "target_geometry_3d": geometry,
        "coordinate_system": heatmap.get("coordinate_system"),
        "hit_centroid": heatmap.get("hit_centroid"),
        "miss_centroid": heatmap.get("miss_centroid"),
        "radial_zone_pct": heatmap.get("radial_zone_pct"),
        "tracking_density_grid": _grid_peak_summary(heatmap.get("tracking_density_grid")),
        "flick_kinetics": {
            "total_flicks_analyzed": int(flick.get("total_flicks_analyzed") or 0),
            "avg_flick_angle_deg": _fmt_metric(flick.get("avg_flick_angle_deg")),
            "avg_peak_angular_velocity_deg_s": _fmt_metric(
                flick.get("avg_peak_angular_velocity_deg_s")
            ),
            "initial_landing_classification_pct": {
                "on_target_initial": _fmt_metric(landing.get("on_target_initial")),
                "overshoot": _fmt_metric(landing.get("overshoot")),
                "undershoot": _fmt_metric(landing.get("undershoot")),
            },
            "avg_overshoot_magnitude_deg": _fmt_metric(flick.get("avg_overshoot_magnitude_deg")),
            "avg_undershoot_magnitude_deg": _fmt_metric(flick.get("avg_undershoot_magnitude_deg")),
            "avg_micro_correction_duration_ms": _fmt_metric(
                flick.get("avg_micro_correction_duration_ms")
            ),
        },
        "reaction_time_funnel_ms": {
            "ttfm_visual_confirmation_avg": _fmt_metric(
                funnel.get("ttfm_visual_confirmation_avg")
            ),
            "primary_flick_transit_avg": _fmt_metric(funnel.get("primary_flick_transit_avg")),
            "micro_correction_avg": _fmt_metric(funnel.get("micro_correction_avg")),
            "trigger_confirmation_delay_avg": _fmt_metric(
                funnel.get("trigger_confirmation_delay_avg")
            ),
            "total_ttfs_avg": _fmt_metric(funnel.get("total_ttfs_avg")),
        },
        "tracking_analysis": {
            "applicable": bool(tracking.get("applicable")),
            "velocity_gain_mean": _fmt_metric(tracking.get("velocity_gain_mean")),
            "steady_state_rmse_deg": _fmt_metric(tracking.get("steady_state_rmse_deg")),
            "time_on_target_pct": _fmt_metric(tracking.get("time_on_target_pct")),
            "max_on_target_streak_ms": _fmt_metric(
                tracking.get("max_on_target_streak_ms")
            ),
            "reversal_reaction_latency_ms_avg": _fmt_metric(
                tracking.get("reversal_reaction_latency_ms_avg")
            ),
            "directional_8way": _directional_8way_summary(tracking.get("directional_8way")),
        },
        "smoothness_and_mechanics": {
            "log_dimensionless_jerk_avg": _fmt_metric(
                smoothness.get("log_dimensionless_jerk_avg")
            ),
            "velocity_cv_steady": _fmt_metric(smoothness.get("velocity_cv_steady"), 3),
            "high_freq_tremor_8_25hz_power_ratio": _fmt_metric(
                smoothness.get("high_freq_tremor_8_25hz_power_ratio"), 3
            ),
            "avg_angular_velocity_deg_s": _fmt_metric(
                smoothness.get("avg_angular_velocity_deg_s")
            ),
            "max_angular_velocity_deg_s": _fmt_metric(
                smoothness.get("max_angular_velocity_deg_s")
            ),
            "click_disturbance": {
                "avg_pre_click_12ms_drift_norm": _fmt_metric(
                    click_dist.get("avg_pre_click_12ms_drift_norm"), 3
                ),
                "click_tension_induced_misses_count": int(
                    click_dist.get("click_tension_induced_misses_count") or 0
                ),
                "dominant_pull_direction": click_dist.get("dominant_pull_direction"),
            },
        },
        "target_switching": {
            "avg_path_efficiency_ratio": _fmt_metric(
                switching.get("avg_path_efficiency_ratio"), 3
            ),
            "avg_overkill_stop_delay_ms": _fmt_metric(
                switching.get("avg_overkill_stop_delay_ms")
            ),
            "nearest_neighbor_selection_optimality_pct": _fmt_metric(
                switching.get("nearest_neighbor_selection_optimality_pct")
            ),
        },
        "shot_event_count": len(shot_events),
        "shot_events": sampled_shots,
        "replay_file": _replay_summary(resolved, data.get("replay_file")),
        "warnings": warnings,
    }
    return result


# ---------------------------------------------------------------------------
# MCP 注册（官方 mcp SDK 缺失时允许纯函数自检，不阻断模块导入）
# ---------------------------------------------------------------------------

try:  # pragma: no cover - 取决于运行环境是否安装 mcp
    # v1.x：FastMCP；v2.x：已更名为 MCPServer（工具注册与 stdio 运行方式保持一致）
    try:
        from mcp.server.fastmcp import FastMCP as _ServerClass  # type: ignore
    except Exception:  # noqa: BLE001 - mcp 2.x 起 FastMCP 更名为 MCPServer
        from mcp.server.mcpserver import MCPServer as _ServerClass  # type: ignore
except Exception:  # noqa: BLE001 - SDK 未安装时降级为纯函数模式
    _ServerClass = None  # type: ignore

SERVER_INSTRUCTIONS = (
    "KovaaK's Telemetry 只读遥测服务：read_telemetry_data 读取 Route 3 单局 JSON 的客观摘要，"
    "read_project_source 读取仓库内源码/文档行区间。所有路径以项目根目录为边界，只读不写。"
)

mcp: Any = None
if _ServerClass is not None:  # pragma: no cover - 需要安装 mcp 才能执行
    # mcp 1.x 的 FastMCP 与 2.x 的 MCPServer 均支持 `name + instructions` 构造与 `.tool()` 注册。
    mcp = _ServerClass("kovaaks-telemetry", instructions=SERVER_INSTRUCTIONS)
    mcp.tool()(read_telemetry_data)
    mcp.tool()(read_project_source)


def main() -> int:
    """启动 stdio MCP Server（供 MCP 客户端拉起）。"""
    if mcp is None:
        print(
            "未安装官方 mcp Python SDK。请先执行 `py -m pip install mcp`，"
            "再用 MCP 客户端启动本文件。",
            flush=True,
        )
        return 1
    mcp.run()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
