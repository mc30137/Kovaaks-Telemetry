"""KovaaK's Telemetry 本地 MCP Server（`kovaaks_mcp_server.py`）。

基于官方 `mcp` Python SDK（FastMCP）提供 Route 3 遥测、仓库源码、本机场景查询与训练处方。

1. `read_telemetry_data(path, include_shot_events=False, max_shot_events=20)`
   —— 解析单份 Route 3 JSON，返回场景预算/正式时长、官方对账、靶面几何
   （碰撞体三态 + 纵横比 + 自愈值）、跟靶八方向最弱扇区、2D 停留密度峰值格、
   回放侧车摘要与逐发事件抽样。只做结构化摘要，不返回应用内评分。
2. `read_project_source(path, start_line=1, end_line=None)`
   —— 在仓库根目录内安全读取文本源码/文档的指定行区间，自动拒绝越界路径与二进制文件。

3. `list_local_scenarios(query, archetype, limit)` 查询已安装的场景、物理签名和真实游玩局数。
4. `write_training_prescription(playlist_name, diagnosis_focus, items)` 写入 KovaaK's 练习清单目录及
   AI Coach 的 state/coach_state.json。服务端决定写入位置。

请保留同目录的 kovaaks_mcp_replay.py（纯计算模块）。

运行方式（stdio，供 Claude Desktop / Cursor / Antigravity 等 MCP 客户端；官方 `mcp` 要求 Python ≥ 3.10，
请先准备一个 Python 3.10+ 环境并 `pip install mcp`）：

    <你的 Python 3.10+ 解释器路径> kovaaks_mcp_server.py

调试自检（不依赖 MCP 客户端；纯函数在 Python 3.8 下同样可用）：

    py -c "import kovaaks_mcp_server as s; print(s.read_project_source('README.md', 1, 5))"
"""

from __future__ import annotations

import json
import os
import re
import sys
import math
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

from kovaaks_mcp_replay import (
    _build_replay_ai_digest_py, _safe_float, _safe_float_or, _safe_int,
    _valid_replay_timing,
)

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
    for part in raw.parts:
        if part not in (raw.anchor, "..") and not _valid_path_component(part):
            return None, "非法路径组件或保留设备名"
    candidate = raw if raw.is_absolute() else (root / raw)
    try:
        resolved = candidate.expanduser().resolve()
        if resolved != root and root not in resolved.parents:
            return None, f"路径越界：{resolved} 不在项目根目录 {root} 内"
        if not resolved.exists():
            return None, f"文件不存在：{resolved}"
        if not resolved.is_file():
            return None, f"不是普通文件：{resolved}"
    except (OSError, ValueError, RuntimeError) as exc:
        return None, f"路径无法解析: {exc}"
    return resolved, None


def _is_binary(path: Path) -> bool:
    try:
        with path.open("rb") as f:
            chunk = f.read(BINARY_SNIFF_BYTES)
    except OSError:
        return True
    return b"\x00" in chunk


def _error(message: str) -> Dict[str, Any]:
    return {"status": "error", "error": message}


def _valid_path_component(name: str) -> bool:
    if (not isinstance(name, str) or not name or name.endswith((" ", "."))
            or any(ch in '<>:"/\\|?*' or ord(ch) < 32 for ch in name)):
        return False
    try:
        return len(name.encode("utf-16-le")) <= 510 and not re.fullmatch(
            r"CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[0-9¹²³]",
            name.split(".", 1)[0].rstrip(" "), re.IGNORECASE)
    except UnicodeEncodeError:
        return False


def _is_safe_replay_filename(name: str) -> bool:
    return _valid_path_component(name) and ".." not in name


def _resolve_within_root(candidate: Path, root: Path) -> Optional[Path]:
    """解析 candidate 并确认其位于 root 目录内（含防符号链接逃逸）。"""
    try:
        resolved = candidate.resolve()
        root_resolved = root.resolve()
    except (OSError, ValueError, RuntimeError):
        return None
    if resolved == root_resolved or root_resolved in resolved.parents:
        return resolved
    return None


def _num(value: Any, digits: int = 4) -> Optional[float]:
    """把 JSON 里的数值安全转成 float（None/字符串/NaN/Inf 均返回 None）。"""
    out = _safe_float(value, None)
    if out is None:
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
        path: 相对项目根目录的路径（也接受根目录内的绝对路径），如 `README.md`、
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

    try:
        size = resolved.stat().st_size
    except OSError as exc:
        return {"status": "error", "error": f"读取失败：{exc}", "resolved_path": str(resolved)}

    if size > MAX_SOURCE_BYTES:
        return {
            "status": "error",
            "error": f"文件过大（{size} B > {MAX_SOURCE_BYTES} B），请改用指定行区间或分段工具",
            "resolved_path": str(resolved),
        }

    if _is_binary(resolved):
        return {"status": "error", "error": f"二进制文件不支持读取：{resolved}", "resolved_path": str(resolved)}

    try:
        text = resolved.read_text(encoding="utf-8", errors="replace")
    except OSError as exc:
        return {"status": "error", "error": f"读取失败：{exc}", "resolved_path": str(resolved)}

    all_lines = text.splitlines()
    total_lines = len(all_lines)

    try:
        start = max(1, int(start_line))
    except (TypeError, ValueError, OverflowError):
        return {"status": "error", "error": "start_line 必须是整数"}
    if end_line is None:
        end = total_lines
    else:
        try:
            end = min(total_lines, max(start, int(end_line)))
        except (TypeError, ValueError, OverflowError):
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
    def finite(token: str) -> float:
        number = float(token)
        if not math.isfinite(number):
            raise ValueError("JSON 数值必须有限")
        return number

    with path.open("r", encoding="utf-8-sig") as fh:
        return json.load(fh, parse_float=finite, parse_constant=finite)


def _grid_peak_summary(grid: Any) -> Optional[Dict[str, Any]]:
    """把 `tracking_density_grid` 压缩为峰值格摘要（不返回 576 个原始计数）。"""
    if not isinstance(grid, dict):
        return None
    cells = grid.get("cells")
    if not isinstance(cells, list) or not cells:
        return None
    grid_size = _safe_int(grid.get("grid_size"), 0)
    extent_r = _safe_float_or(grid.get("extent_r"), 0.0)
    if grid_size <= 0 or len(cells) < grid_size * grid_size:
        return None

    peak_idx = max(range(grid_size * grid_size), key=lambda i: _safe_int(cells[i], 0))
    row, col = divmod(peak_idx, grid_size)
    peak_u = (col + 0.5) / grid_size * 2.0 * extent_r - extent_r
    peak_v = extent_r - (row + 0.5) / grid_size * 2.0 * extent_r
    total = sum(max(0, _safe_int(v, 0)) for v in cells)
    peak_count = max(0, _safe_int(cells[peak_idx], 0))
    peak_share = ((peak_count * 10000) // total) / 100.0 if total > 0 else 0.0
    return {
        "grid_size": grid_size,
        "extent_r": round(extent_r, 2),
        "total_samples": _safe_int(grid.get("total_samples"), 0),
        "in_bounds_samples": _safe_int(grid.get("in_bounds_samples"), 0),
        "peak_cell": {
            "row": row,
            "col": col,
            "u_r": round(peak_u, 2) if math.isfinite(peak_u) else 0.0,
            "v_r": round(peak_v, 2) if math.isfinite(peak_v) else 0.0,
        },
        "peak_count": peak_count,
        "peak_share_pct": peak_share,
    }


def _directional_8way_summary(directional: Any, min_frames: int = 20) -> Optional[Dict[str, Any]]:
    """汇总跟枪八方向最弱/最强扇区（过滤样本不足的扇区）。"""
    if not isinstance(directional, dict):
        return None
    valid = [
        (name, stat)
        for name, stat in directional.items()
        if isinstance(stat, dict) and _safe_int(stat.get("sample_frames"), 0) >= min_frames
        and _safe_float(stat.get("time_on_target_pct")) is not None
    ]
    if len(valid) < 2:
        return None
    valid.sort(key=lambda item: float(item[1]["time_on_target_pct"]))
    weakest, strongest = valid[0], valid[-1]
    if float(weakest[1]["time_on_target_pct"]) == float(strongest[1]["time_on_target_pct"]):
        return None

    def _one(item: Tuple[str, Dict[str, Any]]) -> Dict[str, Any]:
        name, stat = item
        return {
            "sector": name,
            "sample_frames": _safe_int(stat.get("sample_frames"), 0),
            "time_on_target_pct": _fmt_metric(stat.get("time_on_target_pct")),
            "velocity_gain_mean": _fmt_metric(stat.get("velocity_gain_mean"))
            if _safe_float_or(stat.get("velocity_gain_mean")) > 0 or _safe_float_or(stat.get("lag_pct")) > 0
            else None,
            "rmse_deg": _fmt_metric(stat.get("rmse_deg")),
        }

    return {"weakest": _one(weakest), "strongest": _one(strongest)}


_ISO_TS_RE = re.compile(
    r"^(\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2})(?::(\d{2})(?:\.(\d+))?)?([Zz]|[+-]\d{2}:\d{2})?$",
    re.ASCII,
)


def _report_start_ms(ts: Any) -> Optional[int]:
    """与 Rust 录制起点一致；独立使用 MCP 时不加载本机游戏目录或 Coach 工作区。"""
    if isinstance(ts, (int, float)) and not isinstance(ts, bool):
        if not 0 <= ts < 2**64:
            return None
        return int(ts * 1000 if ts < 100_000_000_000 else ts)
    if not isinstance(ts, str):
        return None
    value = ts.strip()
    digits = value[:-1] if value.endswith(("Z", "z")) else value
    if digits and digits.isascii() and digits.isdigit():
        digits = digits.lstrip("0") or "0"
        if len(digits) > 20:
            return None
        epoch = int(digits)
        if epoch >= 2**64:
            return None
        return epoch * 1000 if epoch < 100_000_000_000 else epoch
    m = _ISO_TS_RE.match(value)
    if not m:
        return None
    ymd_hm, sec, frac, tz = m.groups()
    iso = ymd_hm
    if sec is not None:
        iso += f":{sec}"
        if frac is not None:
            iso += "." + (frac + "000")[:3]
    if tz in ("Z", "z"):
        iso += "+00:00"
    elif tz is not None:
        if int(tz[1:3]) > 23 or int(tz[-2:]) > 59:
            return None
        iso += f"{tz[:3]}:{tz[-2:]}"
    try:
        stamp = datetime.fromisoformat(iso)
    except ValueError:
        return None
    if stamp.tzinfo is None:
        stamp = stamp.replace(tzinfo=timezone.utc)
    delta = stamp - datetime(1970, 1, 1, tzinfo=timezone.utc)
    if delta.days < 0:
        return None
    return (delta.days * 86400 + delta.seconds) * 1000 + delta.microseconds // 1000


def _replay_summary(
    report_path: Path,
    replay_name: Any,
    meta: Dict[str, Any],
    replay_tier: str = "L2",
    replay_start_sec: Optional[float] = None,
    replay_end_sec: Optional[float] = None,
    is_beam: bool = False,
) -> Optional[Dict[str, Any]]:
    """读取回放侧车摘要，并按 replay_tier (L1/L2/L3) 提取 2s 节奏流、空枪前 350ms 微距回放或连续轨迹。"""
    if not isinstance(replay_name, str) or not replay_name.strip():
        return None
    clean_name = replay_name.strip()
    if clean_name != replay_name or not _is_safe_replay_filename(clean_name):
        return {
            "file": replay_name,
            "exists": False,
            "sidecar_source": "rejected",
            "error": "非法 replay_file：仅允许纯文件名，拒绝路径分隔符、上级目录、驱动器前缀或绝对路径",
        }
    if not clean_name.endswith(".replay.json"):
        return {
            "file": clean_name,
            "exists": False,
            "sidecar_source": "rejected",
            "error": "回放与本局的场景或起点不匹配，或回放格式无效",
        }

    root = project_root()
    cand_same = report_path.parent / clean_name
    resolved_same = _resolve_within_root(cand_same, root)
    if resolved_same is None:
        return {
            "file": replay_name,
            "exists": False,
            "sidecar_source": "rejected",
            "error": f"replay_file 路径越界：不在项目根目录 {root} 内",
        }

    sidecar: Optional[Path] = None
    sidecar_source = "missing"
    if resolved_same.is_file():
        sidecar = resolved_same
        sidecar_source = "same_dir"
    else:
        # 兼容从 exported_sessions/<date>/ 回退到 output/sessions/<date>/ 查找同文件名侧车
        parent_name = report_path.parent.name
        if _is_safe_replay_filename(parent_name):
            cand_alt = root / "output" / "sessions" / parent_name / clean_name
            resolved_alt = _resolve_within_root(cand_alt, root)
            if resolved_alt is None:
                return {
                    "file": replay_name,
                    "exists": False,
                    "sidecar_source": "rejected",
                    "error": f"replay_file 路径越界：不在项目根目录 {root} 内",
                }
            if resolved_alt.is_file():
                sidecar = resolved_alt
                sidecar_source = "fallback_sessions_dir"

    summary: Dict[str, Any] = {
        "file": clean_name,
        "exists": sidecar is not None and sidecar.is_file(),
        "sidecar_source": sidecar_source,
    }
    if sidecar is None or not sidecar.is_file():
        return summary
    try:
        summary["size_kb"] = round(sidecar.stat().st_size / 1024.0, 1)
        data = _load_json(sidecar)
        if isinstance(data, dict):
            frames_raw = data.get("frames")
            start = _report_start_ms(meta.get("timestamp_utc"))
            start_raw = data.get("session_start_utc_ms")
            if (data.get("replay_version") != "1.0.0"
                    or not isinstance(meta.get("scenario_name"), str) or not meta["scenario_name"].strip()
                    or data.get("scenario_name") != meta["scenario_name"]
                    or start is None or start < 0
                    or isinstance(start_raw, bool) or not isinstance(start_raw, int) or start_raw != start
                    or not _valid_replay_timing(frames_raw, data.get("duration_ms"))):
                return {"file": clean_name, "exists": False, "sidecar_source": "rejected",
                        "error": "回放与本局的场景或起点不匹配，或回放格式无效"}
            events_raw = data.get("events")
            catalog_raw = data.get("target_catalog")
            summary["replay_version"] = data.get("replay_version")
            summary["duration_ms"] = data.get("duration_ms")
            summary["base_interval_ms"] = data.get("base_interval_ms")
            summary["frame_count"] = len(frames_raw) if isinstance(frames_raw, list) else 0
            summary["event_count"] = len(events_raw) if isinstance(events_raw, list) else 0
            summary["target_catalog_size"] = len(catalog_raw) if isinstance(catalog_raw, list) else 0
            summary["is_truncated_window"] = bool(data.get("is_truncated_window"))
            tier_u = (replay_tier or "L2").strip().upper()
            if tier_u in ("L2", "L3") or replay_start_sec is not None or replay_end_sec is not None:
                summary["ai_digest"] = _build_replay_ai_digest_py(
                    data,
                    tier=tier_u,
                    start_sec=replay_start_sec,
                    end_sec=replay_end_sec,
                    is_beam=is_beam,
                )
        else:
            raise ValueError("回放顶层应为对象")
    except (OSError, ValueError, TypeError, KeyError, IndexError, OverflowError, RecursionError):
        return {"file": clean_name, "exists": False, "sidecar_source": "rejected",
                "parse_error": True, "error": "回放文件读取或解析失败，已忽略"}
    return summary


def _geometry_summary(heatmap: Dict[str, Any]) -> Dict[str, Any]:
    """主目标几何：碰撞体三态 + 纵横比 + 旧存档胶囊自愈值。"""
    kind = _safe_int(heatmap.get("primary_collider_kind"), 0)
    aspect = _safe_float_or(heatmap.get("primary_target_aspect"), 0.0)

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


def _count_compact_csv_shots(compact_csv: Any) -> int:
    if not isinstance(compact_csv, str) or not compact_csv.strip():
        return 0
    cnt = 0
    in_csv = False
    for line in compact_csv.splitlines():
        s = line.strip()
        if s.startswith("```csv"):
            in_csv = True
            continue
        if s.startswith("```"):
            if in_csv:
                break
            continue
        if s.startswith("id,t_s,"):
            in_csv = True
            continue
        if in_csv and s and "," in s:
            cnt += 1
    return cnt


def read_telemetry_data(
    path: str,
    include_shot_events: bool = False,
    max_shot_events: int = 20,
    replay_tier: Optional[str] = None,
    replay_start_sec: Optional[float] = None,
    replay_end_sec: Optional[float] = None,
    summary_only: bool = False,
) -> Dict[str, Any]:
    """解析单份 Route 3 遥测 JSON，返回可直接用于教练诊断的结构化摘要。

    Args:
        path: 相对项目根目录的 JSON 路径，如
            `output/sessions/2026-11-30/Air_Pure_Easier_No_UFO_1796001440.json`。
        include_shot_events: 是否附带逐发事件抽样或紧凑 CSV 表（默认 False，避免上下文膨胀）。
        max_shot_events: 逐发事件抽样上限（1–200）。
        replay_tier: 回放信息档位（默认 `None` 自动跟随 JSON 中的 `export_replay_tier`，历史无标注默认 `L2`）：
            传入 `L1`/`L2`/`L3` 可强制覆盖。`L1` 仅返回侧车基础统计；`L2` 提取 2s 节奏流与空枪前 350ms 靶面微回放；
            `L3` 额外返回整局 10Hz 连续预投影轨迹流。
        replay_start_sec: 可选回放切片起始时间（秒）。与 `replay_end_sec` 配合且窗口 <= 10s 时，按 125Hz（每 8ms）逐帧输出微距轨迹。
        replay_end_sec: 可选回放切片结束时间（秒）。若倒置会自动交换区间。
        summary_only: 普通复盘只读客观局部摘要、不读取回放；此选项不改变任何导出档位。明确切片或逐发请求优先完整输出。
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
    except (ValueError, RecursionError) as exc:
        return {"status": "error", "error": f"JSON 解析失败：{exc}", "resolved_path": str(resolved)}

    if not isinstance(data, dict):
        return {"status": "error", "error": "顶层不是 JSON 对象，非 Route 3 报告", "resolved_path": str(resolved)}

    # 侧车和主报告是两类证据，保持独立摘要路径。
    if replay_tier is not None and not isinstance(replay_tier, str):
        return _error("回放档位必须是字符串")
    if "replay_version" in data and "frames" in data and "session_meta" not in data:
        if data["replay_version"] != "1.0.0" or not _valid_replay_timing(data["frames"], data.get("duration_ms")):
            return _error("回放版本、时长或帧数据无效")
        return _summarize_direct_sidecar(resolved, data, replay_tier, replay_start_sec, replay_end_sec)
    return _summarize_report(resolved, data, include_shot_events, max_shot_events,
                             replay_tier, replay_start_sec, replay_end_sec, summary_only)


def _summarize_direct_sidecar(
    resolved: Path, data: Dict[str, Any], replay_tier: Optional[str],
    replay_start_sec: Optional[float], replay_end_sec: Optional[float],
) -> Dict[str, Any]:
    try:
        catalog = data.get("target_catalog")
        frames_raw = data.get("frames")
        events_raw = data.get("events")
        map_boxes_raw = data.get("map_boxes")
        tier_u = (replay_tier or "L2").strip().upper()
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
            "frame_count": len(frames_raw) if isinstance(frames_raw, list) else 0,
            "event_count": len(events_raw) if isinstance(events_raw, list) else 0,
            "target_catalog_size": len(catalog) if isinstance(catalog, list) else 0,
            "map_box_count": len(map_boxes_raw) if isinstance(map_boxes_raw, list) else 0,
            "is_truncated_window": bool(data.get("is_truncated_window")),
            "ai_digest": _build_replay_ai_digest_py(
                data,
                tier=tier_u,
                start_sec=replay_start_sec,
                end_sec=replay_end_sec,
            )
            if (tier_u in ("L2", "L3") or replay_start_sec is not None or replay_end_sec is not None)
            else None,
        }
    except (OSError, ValueError, TypeError, KeyError, OverflowError) as exc:
        return {"status": "error", "error": f"回放侧车解析失败：{exc}", "resolved_path": str(resolved)}



def _summarize_report(
    resolved: Path, data: Dict[str, Any], include_shot_events: bool,
    max_shot_events: int, replay_tier: Optional[str],
    replay_start_sec: Optional[float], replay_end_sec: Optional[float],
    summary_only: bool = False,
) -> Dict[str, Any]:
    meta = data.get("session_meta")
    if not isinstance(meta, dict):
        return _error("缺失或无效的 session_meta")
    if any(not isinstance(meta.get(key, ""), str) for key in ("scenario_name", "scenario_hash")):
        return _error("无效的场景名称或哈希")
    if "duration_sec" in meta and (type(meta["duration_sec"]) not in (int, float)
                                   or not 0 <= meta["duration_sec"] <= sys.float_info.max):
        return _error("无效的对局时长")
    heatmap = data.get("accuracy_heatmap") or {}
    if not isinstance(heatmap, dict):
        heatmap = {}
    tracking = data.get("tracking_analysis") or {}
    if not isinstance(tracking, dict):
        tracking = {}
    if "applicable" in tracking and type(tracking["applicable"]) is not bool:
        return _error("无效的跟靶适用标记")
    # 低速无增益/未折返是占位零；有四分位时均值零才是观测。
    gain = _safe_float(tracking.get("velocity_gain_mean"))
    quartiles = tracking.get("velocity_gain_p25_p75")
    observed = (isinstance(quartiles, list) and len(quartiles) == 2
                and all(_safe_float(v) is not None for v in quartiles))
    if not tracking.get("applicable") or (gain == 0 and not observed):
        gain = None
    reversal = _safe_float_or(tracking.get("reversal_reaction_latency_ms_avg"))
    integrity = meta.get("integrity_check", {})
    if not isinstance(integrity, dict):
        return _error("无效的 integrity_check")
    for key in ("perf_file_matched", "incomplete_frame_data", "pause_detected"):
        if key in integrity and type(integrity[key]) is not bool:
            return _error(f"无效的对账标记 {key}")
    for key in ("telemetry_shots_fired", "telemetry_shots_hit", "official_shots_fired", "official_shots_hit",
                "opening_baseline_compensated_fired", "opening_baseline_compensated_hit"):
        if key in integrity and (type(integrity[key]) is not int or not 0 <= integrity[key] <= 0xFFFFFFFF):
            return _error(f"无效的对账计数 {key}")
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
    pauses = integrity.get("official_pauses")
    pause_unknown = pauses is not None and (not isinstance(pauses,(list,tuple)) or
        len(pauses)!=2 or type(pauses[0]) is not int or type(pauses[1]) not in (int,float) or
        pauses[0]!=0 or pauses[1]!=0)
    duration = integrity.get("duration_unverified")
    unverified_window = bool(integrity.get("pause_detected") or duration is not None and duration is not False or pause_unknown)
    backfill = heatmap.get("coordinate_system") == "backfilled_rawinput_only_no_3d_target_pos"
    integrity_conflict = bool(integrity.get("incomplete_frame_data") or
        ((integrity.get("perf_file_matched") or integrity.get("official_shots_fired")) and
         any((integrity.get("official_shots_"+f) or 0) != (integrity.get("telemetry_shots_"+f) or 0) for f in ("fired","hit"))))
    synthetic = meta.get("scenario_hash") in ("live_telemetry_verify","a8f9d2c1e4b5")
    motion_unverified = unverified_window or synthetic or (not backfill and integrity_conflict)
    if motion_unverified:
        warnings.append("暂停、合成、时长或计数对账不完整；不能当作连续完整动作证据。")
    if geometry["collider_kind"] not in (0, 1, 2):
        warnings.append(f"未知 primary_collider_kind={geometry['collider_kind']}，按 Sphere 处理")
    if geometry["legacy_capsule_healed"]:
        warnings.append("旧存档胶囊纵横比 < 1.0，已按 1.0 + aspect 自愈，建议重新导出")

    shot_events = data.get("shot_events") or []
    if not isinstance(shot_events, list):
        shot_events = []
    compact_csv = data.get("shot_events_compact_csv")
    shot_count = len(shot_events) if shot_events else _count_compact_csv_shots(compact_csv)
    sampled_shots: Optional[List[Dict[str, Any]]] = None
    if include_shot_events and shot_events:
        limit = max(1, min(_safe_int(max_shot_events, 20), 200))
        sampled_shots = [s for s in shot_events[:limit] if isinstance(s, dict)]

    explicit_tier = (replay_tier or "").strip().upper()
    exported_tier = str(data.get("export_replay_tier") or "").strip().upper()
    effective_tier = (
        explicit_tier
        if explicit_tier in ("L1", "L2", "L3")
        else (exported_tier if exported_tier in ("L1", "L2", "L3") else "L2")
    )
    has_slice = replay_start_sec is not None or replay_end_sec is not None
    embedded_digest = data.get("replay_ai_digest")
    digest_status = data.get("replay_digest_status")
    if digest_status in ("omitted_tier1", "unavailable_sidecar_missing_or_corrupt"):
        embedded_digest = None
    has_embedded = isinstance(embedded_digest, str) and bool(embedded_digest.strip())
    if (not has_slice and effective_tier == "L3" and exported_tier == "L2"
            and not data.get("replay_file") and has_embedded):
        effective_tier = "L2"
        warnings.append("本次导出仅含 L2 摘要。查看 L3 轨迹需从原始对局重新导出。")
    if (not data.get("replay_file") and digest_status != "omitted_tier1"
            and (not has_embedded or has_slice)):
        warnings.append("无回放侧车（replay_file 缺失）")
    can_reuse_embedded = (
        not has_slice
        and effective_tier != "L1"
        and has_embedded
        and (effective_tier == "L2" or exported_tier == "L3")
    )
    compact = summary_only and not has_slice and not include_shot_events and not explicit_tier
    replay_summary_obj = None if compact else _replay_summary(
        resolved,
        data.get("replay_file"),
        meta,
        replay_tier="L1" if can_reuse_embedded else effective_tier,
        replay_start_sec=replay_start_sec,
        replay_end_sec=replay_end_sec,
        is_beam=bool(data.get("is_beam_tracking_session")),
    )
    if replay_summary_obj and replay_summary_obj.get("error"):
        warnings.append(replay_summary_obj["error"])
    if can_reuse_embedded and not compact:
        if replay_summary_obj is None:
            replay_summary_obj = {"file": data.get("replay_file"), "exists": False}
        if effective_tier == "L2":
            # L3 的最后一节是整段轨迹，显式降档不能原样返回。
            embedded_digest = re.split(
                r"(?m)^[ \t]*- (?:三档专属|Tier 3 Exclusive) ·", embedded_digest, maxsplit=1
            )[0].rstrip()
        replay_summary_obj["embedded_ai_digest"] = embedded_digest

    try:
        result: Dict[str, Any] = {
            "status": "ok",
            "resolved_path": str(resolved),
            "relative_path": str(resolved.relative_to(project_root())).replace("\\", "/"),
            "schema_version": data.get("schema_version"),
            "export_replay_tier": data.get("export_replay_tier"),
            "effective_replay_tier": effective_tier,
            "scenario_name": meta.get("scenario_name"),
            "scenario_hash": meta.get("scenario_hash"),
            "timestamp_utc": meta.get("timestamp_utc"),
            "duration_sec": _num(meta.get("duration_sec"), 2),
            "scenario_budget_sec": _num(meta.get("scenario_budget_sec"), 2),
            "sampling_rate_hz": _num(meta.get("sampling_rate_hz"), 2),
            "raw_input_rate_hz": _num(meta.get("raw_input_rate_hz"), 2),
            "fov_horizontal": _num(meta.get("fov_horizontal"), 1),
            "is_beam_tracking_session": bool(data.get("is_beam_tracking_session")),
            "integrity_check": {
                "incomplete_frame_data": bool(integrity.get("incomplete_frame_data")),
                "pause_detected": bool(integrity.get("pause_detected")),
                "official_pauses": integrity.get("official_pauses"),
                "duration_unverified": bool(integrity.get("duration_unverified")),
                "perf_file_matched": bool(integrity.get("perf_file_matched")),
                "official_shots_hit": integrity.get("official_shots_hit"),
                "official_shots_fired": integrity.get("official_shots_fired"),
                "telemetry_shots_hit": integrity.get("telemetry_shots_hit"),
                "telemetry_shots_fired": integrity.get("telemetry_shots_fired"),
                "official_score": _num(integrity.get("official_score"), 2),
                "opening_baseline_compensated_fired": _safe_int(
                    integrity.get("opening_baseline_compensated_fired"), 0
                ),
                "opening_baseline_compensated_hit": _safe_int(
                    integrity.get("opening_baseline_compensated_hit"), 0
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
                "total_flicks_analyzed": _safe_int(flick.get("total_flicks_analyzed"), 0),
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
                "velocity_gain_mean": _fmt_metric(gain),
                "steady_state_rmse_deg": _fmt_metric(tracking.get("steady_state_rmse_deg")),
                "time_on_target_pct": _fmt_metric(tracking.get("time_on_target_pct")),
                "max_on_target_streak_ms": _fmt_metric(
                    tracking.get("max_on_target_streak_ms")
                ),
                "reversal_reaction_latency_ms_avg": _fmt_metric(reversal)
                if tracking.get("applicable") and reversal > 0 else None,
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
                    "click_tension_induced_misses_count": _safe_int(
                        click_dist.get("click_tension_induced_misses_count"), 0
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
            "shot_event_count": shot_count,
            "shot_events": sampled_shots,
            "shot_events_compact_csv": compact_csv if (include_shot_events and not shot_events and isinstance(compact_csv, str)) else None,
            "replay_file": replay_summary_obj,
            "warnings": warnings,
        }
    except (OSError, ValueError, TypeError, KeyError, OverflowError) as exc:
        return {"status": "error", "error": f"遥测摘要解析失败：{exc}", "resolved_path": str(resolved)}
    if compact:
        # 只省略重复轨迹及不适用族，所有完整数据仍可用原接口获取。
        result["summary_only"] = True
        result["replay_file"] = {"detail": "deferred", "export_tier": data.get("export_replay_tier")}
        result.pop("shot_events", None)
        result.pop("shot_events_compact_csv", None)
        if result.get("is_beam_tracking_session"):
            result.pop("flick_kinetics", None)
            result.pop("reaction_time_funnel_ms", None)
            result.get("smoothness_and_mechanics", {}).pop("click_disturbance", None)
        if not tracking.get("applicable"):
            result["tracking_analysis"] = {"applicable": False}
        if heatmap.get("coordinate_system") == "backfilled_rawinput_only_no_3d_target_pos":
            for key in ("hit_centroid", "miss_centroid", "radial_zone_pct", "tracking_density_grid"):
                result.pop(key, None)
        if motion_unverified:
            for key in ("hit_centroid","miss_centroid","radial_zone_pct","tracking_density_grid",
                        "flick_kinetics","reaction_time_funnel_ms","tracking_analysis","smoothness_and_mechanics",
                        "target_switching","directional_anisotropy_8way","intra_run_fatigue_segments"):
                result.pop(key, None)
        result.pop("resolved_path", None)
    return result


def _add_coach_tool_directory() -> None:
    """只定位服务自带或随服务部署的工具；数据工作区覆盖项不能用作模块搜索路径。"""
    server_dir = Path(__file__).resolve().parent
    for directory in (server_dir / "assets" / "ai_coach_template", server_dir, server_dir / "output" / "ai coach"):
        if (directory / "ac_brief.py").is_file():
            if str(directory) not in sys.path:
                sys.path.insert(0, str(directory))
            return
    raise FileNotFoundError("服务目录中找不到 AI Coach 的 ac_brief.py")


def _coach_module() -> Any:
    _add_coach_tool_directory()
    import ac_brief
    return ac_brief


def _coach_workspace() -> Path:
    """目标、处方和场景历史使用同一个数据根；不改变 MCP 读取源码的权限。"""
    override = os.environ.get("KOVAAKS_COACH_WORKSPACE", "").strip()
    if override:
        workspace = Path(override).expanduser()
        if not (workspace / "state/coach_state.json").is_file():
            raise ValueError("KOVAAKS_COACH_WORKSPACE 指向未初始化的教练工作区，请检查路径。")
        return workspace
    root = project_root()
    if (root / "output").is_dir() or (root / "assets" / "ai_coach_template").is_dir():
        return root / "output" / "ai coach"
    return Path.cwd()


def _training_goals_module():
    _add_coach_tool_directory()
    import training_goals
    return training_goals


def training_goal_capabilities() -> Dict[str, Any]:
    """查询声明式目标的指标、比较运算、窗口、适用规则和示例。"""
    try:
        return _training_goals_module().capabilities()
    except (ImportError, OSError, ValueError, TypeError) as exc:
        return _error(str(exc))


def create_training_goal(definition: Dict[str, Any]) -> Dict[str, Any]:
    """创建声明式目标；不执行任意代码，进度由桌面软件在训练间隙确定性判定。"""
    try:
        return _training_goals_module().create(_coach_workspace(), definition)
    except (ImportError, OSError, ValueError, TypeError) as exc:
        return _error(str(exc))


def query_training_goals(goal_id: str = "", include_history: bool = False, limit: int = 30, offset: int = 0) -> Dict[str, Any]:
    """查询最后一次桌面判定的目标与进度；null 表示待计算，历史可分页。"""
    try:
        return _training_goals_module().query(_coach_workspace(), goal_id, include_history, limit, offset)
    except (ImportError, OSError, ValueError, TypeError) as exc:
        return _error(str(exc))


def modify_training_goal(goal_id: str, expected_revision: int, definition: Dict[str, Any]) -> Dict[str, Any]:
    """更新活动目标并保留旧版本与进度；默认新起点，不继承旧统计。"""
    try:
        return _training_goals_module().modify(_coach_workspace(), goal_id, expected_revision, definition)
    except (ImportError, OSError, ValueError, TypeError) as exc:
        return _error(str(exc))


def manage_training_goal(goal_id: str, expected_revision: int, action: str) -> Dict[str, Any]:
    """cancel 取消活动目标；archive 归档已结束目标。均保留定义和证据。"""
    try:
        return _training_goals_module().manage(_coach_workspace(), goal_id, expected_revision, action)
    except (ImportError, OSError, ValueError, TypeError) as exc:
        return _error(str(exc))


def list_local_scenarios(query: str = "", archetype: str = "", limit: int = 40) -> Dict[str, Any]:
    """只读查询本机 .sce 的真实文件名、物理题型、物理签名与 Route 3 游玩局数。"""
    try:
        coach = _coach_module()
        rows = coach.local_scenario_catalog(query, archetype, limit, coach_dir=str(_coach_workspace()))
        return {
            "status": "ok", "scenario_dirs": [coach.pp.KOVAAK_LOCAL_SCE_DIR, coach.pp.KOVAAK_WORKSHOP_SCE_DIR],
            "count": len(rows), "scenarios": rows,
        }
    except (ImportError, OSError, ValueError) as exc:
        return _error(str(exc))


def write_training_prescription(
    playlist_name: str, diagnosis_focus: str, items: List[Dict[str, Any]],
) -> Dict[str, Any]:
    """将 1 至 8 项练习写入 KovaaK's 练习清单与当前进度账本。每项含 scenario_name、target_runs（正整数）、
    target_metric_goal（指标阈值）和 action_cue（动作口诀）。返回实际文件路径与场景数。
    """
    try:
        coach = _coach_module()
        # 客户端仅提供练习清单名和练习内容。共用写入器在任何写入前校验文件名及路径重定向。
        workspace = _coach_workspace()
        return coach.write_kovaaks_playlist_and_prescription(
            playlist_name, diagnosis_focus, items,
            playlists_dirs=coach.resolve_kovaaks_playlists_dirs(), coach_dir=str(workspace),
        )
    except (ImportError, OSError, ValueError) as exc:
        return _error(str(exc))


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
    "read_telemetry_data 与 read_project_source 分别读取项目内的 Route 3 客观遥测与源码。"
    "布置练习前先用 list_local_scenarios 核实已安装场景、物理特征与游玩局数。"
    "再用 write_training_prescription 写入 KovaaK's 练习清单和 AI Coach 的 state/coach_state.json，"
    "按返回结果报告练习清单文件名与场景数。声明式目标先查询 training_goal_capabilities，再创建、查询及管理；进度由桌面引擎计算。"
)

mcp: Any = None
if _ServerClass is not None:  # pragma: no cover - 需要安装 mcp 才能执行
    # mcp 1.x 的 FastMCP 与 2.x 的 MCPServer 均支持 `name + instructions` 构造与 `.tool()` 注册。
    mcp = _ServerClass("kovaaks-telemetry", instructions=SERVER_INSTRUCTIONS)
    mcp.tool()(read_telemetry_data)
    mcp.tool()(read_project_source)
    mcp.tool()(list_local_scenarios)
    mcp.tool()(write_training_prescription)
    mcp.tool()(training_goal_capabilities)
    mcp.tool()(create_training_goal)
    mcp.tool()(query_training_goals)
    mcp.tool()(modify_training_goal)
    mcp.tool()(manage_training_goal)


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
