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
from pathlib import Path, PureWindowsPath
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
#: 回放 2s 窗口最大数量（1800 * 2s = 1 小时，防止异常 duration_ms 导致挂死）
MAX_REPLAY_2S_WINDOWS = 1800
MAX_REPLAY_DURATION_MS = MAX_REPLAY_2S_WINDOWS * 2000
#: L3 / 切片连续轨迹最大输出行数（防止极端参数导致循环挂死）
MAX_REPLAY_L3_ROWS = 36000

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
        with path.open("rb") as f:
            chunk = f.read(BINARY_SNIFF_BYTES)
    except OSError:
        return True
    return b"\x00" in chunk


def _error(message: str) -> Dict[str, Any]:
    return {"status": "error", "error": message}


def _safe_int(value: Any, default: int = 0) -> int:
    if value is None or isinstance(value, bool):
        return default
    if isinstance(value, float) and (math.isnan(value) or math.isinf(value)):
        return default
    try:
        return int(value)
    except (TypeError, ValueError, OverflowError):
        return default


def _safe_float(value: Any, default: Optional[float] = None) -> Optional[float]:
    if value is None or isinstance(value, bool):
        return default
    try:
        out = float(value)
    except (TypeError, ValueError, OverflowError):
        return default
    if math.isnan(out) or math.isinf(out):
        return default
    return out


def _safe_float_or(value: Any, default: float = 0.0) -> float:
    out = _safe_float(value, None)
    return out if out is not None else default


def _is_safe_replay_filename(name: str) -> bool:
    """仅允许纯文件名：拒绝路径分隔符、上级目录、驱动器前缀、NUL 字节或绝对路径。"""
    if not name or name in (".", ".."):
        return False
    if any(ch in name for ch in ("/", "\\", ":", "\x00")):
        return False
    if ".." in name:
        return False
    if os.path.isabs(name) or Path(name).is_absolute():
        return False
    if PureWindowsPath(name).drive or PureWindowsPath(name).is_absolute():
        return False
    if Path(name).name != name:
        return False
    return True


def _resolve_within_root(candidate: Path, root: Path) -> Optional[Path]:
    """解析 candidate 并确认其位于 root 目录内（含防符号链接逃逸）。"""
    try:
        resolved = candidate.resolve()
        root_resolved = root.resolve()
    except OSError:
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
    with path.open("r", encoding="utf-8", errors="replace") as fh:
        return json.load(fh)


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


def _camera_basis_ue4(pitch_deg: float, yaw_deg: float) -> Tuple[List[float], List[float], List[float]]:
    pr = math.radians(pitch_deg)
    yr = math.radians(yaw_deg)
    sp, cp = math.sin(pr), math.cos(pr)
    sy, cy = math.sin(yr), math.cos(yr)
    fwd = [cp * cy, cp * sy, sp]
    right = [-sy, cy, 0.0]
    up = [-sp * cy, -sp * sy, cp]
    return fwd, right, up


def _project_ray_to_target_plane_py(
    cam_pos: List[float],
    target_pos: List[float],
    pitch_deg: float,
    yaw_deg: float,
) -> Optional[Tuple[float, float]]:
    rx = target_pos[0] - cam_pos[0]
    ry = target_pos[1] - cam_pos[1]
    rz = target_pos[2] - cam_pos[2]
    dist_sq = rx * rx + ry * ry + rz * rz
    if dist_sq < 1.0:
        return None
    dist = math.sqrt(dist_sq)
    td = [rx / dist, ry / dist, rz / dist]
    horiz = math.sqrt(td[0] * td[0] + td[1] * td[1])
    if horiz > 1e-4:
        pu = [-td[1] / horiz, td[0] / horiz, 0.0]
    else:
        pu = [0.0, 1.0, 0.0]
    pv = [
        -td[2] * pu[1],
        td[2] * pu[0],
        td[0] * pu[1] - td[1] * pu[0],
    ]
    ray, _, _ = _camera_basis_ue4(pitch_deg, yaw_deg)
    cos_t = ray[0] * td[0] + ray[1] * td[1] + ray[2] * td[2]
    if cos_t <= 0.1:
        return None
    scale = dist / cos_t
    hx = ray[0] * scale - rx
    hy = ray[1] * scale - ry
    hz = ray[2] * scale - rz
    du = hx * pu[0] + hy * pu[1] + hz * pu[2]
    dv = hx * pv[0] + hy * pv[1] + hz * pv[2]
    return du, dv


def _shape_r_norm_py(du_cm: float, dv_cm: float, r_cm: float, h_cm: float, kind: int) -> Tuple[float, float, float]:
    rs = max(float(r_cm or 45.0), 0.5)
    hs = max(float(h_cm or rs), 0.5)
    ur = du_cm / rs
    vr = dv_cm / rs
    if kind == 2:
        rn = max(abs(du_cm) / rs, abs(dv_cm) / hs)
    elif kind == 1:
        spine = max(hs - rs, 0.0)
        dy_c = max(abs(dv_cm) - spine, 0.0)
        rn = math.sqrt(du_cm * du_cm + dy_c * dy_c) / rs
    else:
        rn = math.sqrt(du_cm * du_cm + dv_cm * dv_cm) / rs
    return round(ur, 3), round(vr, 3), round(rn, 3)


def _angular_speed_py(f_prev: Dict[str, Any], f_curr: Dict[str, Any]) -> float:
    dt = float(f_curr["t_ms"]) - float(f_prev["t_ms"])
    if dt <= 0.5:
        return 0.0
    dp = float(f_curr["pitch_deg"]) - float(f_prev["pitch_deg"])
    dy = (float(f_curr["yaw_deg"]) - float(f_prev["yaw_deg"])) % 360.0
    if dy > 180.0:
        dy -= 360.0
    elif dy < -180.0:
        dy += 360.0
    dy_eff = dy * math.cos(math.radians(float(f_prev["pitch_deg"])))
    return round(math.sqrt(dp * dp + dy_eff * dy_eff) / (dt * 0.001), 1)


def _rebuild_replay_frames_py(data: Dict[str, Any]) -> Tuple[List[Dict[str, Any]], Dict[int, Dict[str, Any]]]:
    catalog: Dict[int, Dict[str, Any]] = {}
    raw_catalog = data.get("target_catalog")
    if isinstance(raw_catalog, list):
        for m in raw_catalog:
            if isinstance(m, dict) and m.get("target_uid") is not None:
                try:
                    catalog[int(m["target_uid"])] = m
                except (TypeError, ValueError, OverflowError):
                    continue
    cam_keys: List[Tuple[int, List[float]]] = []
    raw_cam_keys = data.get("cam_keys")
    if isinstance(raw_cam_keys, list):
        for k in raw_cam_keys:
            if isinstance(k, list) and len(k) == 2 and isinstance(k[1], list) and len(k[1]) >= 3:
                t_k = _safe_int(k[0], -1)
                c0 = _safe_float(k[1][0], None)
                c1 = _safe_float(k[1][1], None)
                c2 = _safe_float(k[1][2], None)
                if t_k >= 0 and c0 is not None and c1 is not None and c2 is not None:
                    cam_keys.append((t_k, [c0, c1, c2]))
    cam_keys.sort(key=lambda x: x[0])
    if not cam_keys:
        orig = data.get("cam_origin_cm")
        if isinstance(orig, list) and len(orig) >= 3:
            cam_keys = [(0, [_safe_float_or(orig[0], 0.0), _safe_float_or(orig[1], 0.0), _safe_float_or(orig[2], 0.0)])]
        else:
            cam_keys = [(0, [0.0, 0.0, 0.0])]

    frames: List[Dict[str, Any]] = []
    alive: List[int] = []
    last_t = 0
    cam_idx = 0
    last_deltas: Dict[int, List[int]] = {}
    raw_frames = data.get("frames")
    if not isinstance(raw_frames, list):
        return frames, catalog
    for row in raw_frames:
        if not isinstance(row, list) or len(row) < 6:
            continue
        try:
            dt_ms = int(row[0])
            pitch_cd = int(row[1])
            yaw_cd = int(row[2])
            primary_uid = int(row[3])
        except (TypeError, ValueError, OverflowError):
            continue
        alive_uids = row[4]
        moved_deltas = row[5]
        last_t += max(0, dt_ms)
        if isinstance(alive_uids, list) and alive_uids:
            parsed_alive: List[int] = []
            for u in alive_uids:
                try:
                    parsed_alive.append(int(u))
                except (TypeError, ValueError, OverflowError):
                    continue
            if parsed_alive:
                alive = sorted(set(parsed_alive))
        if isinstance(moved_deltas, list):
            for md in moved_deltas:
                if isinstance(md, list) and len(md) >= 4:
                    try:
                        last_deltas[int(md[0])] = [int(md[1]), int(md[2]), int(md[3])]
                    except (TypeError, ValueError, OverflowError):
                        continue
        while cam_idx + 1 < len(cam_keys) and cam_keys[cam_idx + 1][0] <= last_t:
            cam_idx += 1
        cam_pos = cam_keys[cam_idx][1]
        targets: Dict[int, List[float]] = {}
        for uid in alive:
            anc = (catalog.get(uid) or {}).get("anchor_pos_cm")
            if not isinstance(anc, list) or len(anc) < 3:
                anc = [0.0, 0.0, 0.0]
            d = last_deltas.get(uid) or [0, 0, 0]
            targets[uid] = [
                _safe_float_or(_safe_float_or(anc[0], 0.0) + _safe_float_or(d[0], 0.0), 0.0),
                _safe_float_or(_safe_float_or(anc[1], 0.0) + _safe_float_or(d[1], 0.0), 0.0),
                _safe_float_or(_safe_float_or(anc[2], 0.0) + _safe_float_or(d[2], 0.0), 0.0),
            ]
        frames.append(
            {
                "t_ms": last_t,
                "cam_pos": cam_pos,
                "pitch_deg": round(_safe_float_or(pitch_cd, 0.0) * 0.01, 2),
                "yaw_deg": round(_safe_float_or(yaw_cd, 0.0) * 0.01, 2),
                "primary_uid": primary_uid,
                "targets": targets,
            }
        )
    return frames, catalog


def _find_frame_at_ms_py(frames: List[Dict[str, Any]], target_ms: float) -> Optional[Dict[str, Any]]:
    if not frames:
        return None
    lo, hi = 0, len(frames) - 1
    while lo < hi:
        mid = (lo + hi + 1) // 2
        if frames[mid]["t_ms"] <= target_ms:
            lo = mid
        else:
            hi = mid - 1
    return frames[lo]


def _build_replay_ai_digest_py(
    replay_data: Dict[str, Any],
    tier: str = "L2",
    start_sec: Optional[float] = None,
    end_sec: Optional[float] = None,
    max_micro_replays: int = 15,
    is_beam: bool = False,
) -> Dict[str, Any]:
    """把 125Hz `.replay.json` 重建为高信息密度、低 Token 的 AI 教练时序摘要与微距回放切片。"""
    tier_u = (tier or "L2").strip().upper()
    frames, catalog = _rebuild_replay_frames_py(replay_data)
    step_ms = 2000
    max_frame_t = max((int(f["t_ms"]) for f in frames), default=0)
    raw_duration_ms = _safe_int(replay_data.get("duration_ms"), 0)
    if raw_duration_ms <= 0:
        duration_ms = max_frame_t
    elif max_frame_t > 0:
        # 用 frames 实际最大时间戳（允许末尾最后一个窗口余量）钳制异常偏大的 duration_ms
        duration_ms = min(raw_duration_ms, max_frame_t + step_ms)
    else:
        duration_ms = raw_duration_ms
    duration_ms = max(0, min(duration_ms, MAX_REPLAY_DURATION_MS))
    raw_events = replay_data.get("events")
    events = raw_events if isinstance(raw_events, list) else []

    # 1. 2秒级节奏时间轴
    pacing_2s: List[Dict[str, Any]] = []
    w0 = 0
    while w0 < duration_ms and frames and len(pacing_2s) < MAX_REPLAY_2S_WINDOWS:
        w1 = min(w0 + step_ms, duration_ms)
        is_last_window = w1 >= duration_ms
        w_frames = [f for f in frames if w0 <= f["t_ms"] <= w1]
        spds: List[float] = []
        on_cnt = 0
        valid_proj_cnt = 0
        for idx in range(0, len(w_frames), max(1, len(w_frames) // 40)):
            fc = w_frames[idx]
            if idx > 0:
                spds.append(_angular_speed_py(w_frames[idx - 1], fc))
            puid = fc["primary_uid"]
            tpos = fc["targets"].get(puid)
            meta = catalog.get(puid)
            if tpos and meta:
                off = _project_ray_to_target_plane_py(fc["cam_pos"], tpos, fc["pitch_deg"], fc["yaw_deg"])
                if off:
                    valid_proj_cnt += 1
                    r_val = _safe_float_or(meta.get("radius_cm"), 45.0)
                    h_val = _safe_float_or(meta.get("half_height_cm"), r_val)
                    _, _, rn = _shape_r_norm_py(
                        off[0],
                        off[1],
                        r_val,
                        h_val,
                        _safe_int(meta.get("collider_kind"), 0),
                    )
                    if rn <= 1.0:
                        on_cnt += 1
        w_evs = []
        for e in events:
            if not isinstance(e, dict):
                continue
            ev_t = _safe_int(e.get("t_offset_ms"), -1)
            if ev_t < 0:
                continue
            if (w0 <= ev_t <= w1) if is_last_window else (w0 <= ev_t < w1):
                w_evs.append(e)
        pacing_row: Dict[str, Any] = {
            "window_s": f"{w0/1000:.0f}-{w1/1000:.0f}s",
            "avg_spd_deg_s": round(sum(spds) / len(spds), 1) if spds else 0.0,
            "peak_spd_deg_s": round(max(spds), 1) if spds else 0.0,
            "on_target_pct": round(on_cnt * 100.0 / valid_proj_cnt, 1) if valid_proj_cnt > 0 else None,
            "valid_proj_samples": valid_proj_cnt,
            "kills": sum(1 for e in w_evs if e.get("event_kind") == 2),
            "hits": None if is_beam else sum(1 for e in w_evs if e.get("event_kind") == 1),
            "misses": None if is_beam else sum(1 for e in w_evs if e.get("event_kind") == 0),
        }
        pacing_2s.append(pacing_row)
        w0 += step_ms

    # 2. 空枪前 350ms 靶面微距慢动作回放（还原 -320ms -> -160ms -> -80ms -> -40ms -> -16ms -> 0ms 轨迹）
    misses = [e for e in events if isinstance(e, dict) and e.get("event_kind") == 0]
    micro_replays: List[Dict[str, Any]] = []
    if misses and frames and tier_u in ("L2", "L3"):
        limit = max(1, min(_safe_int(max_micro_replays, 15), 40))
        stride = max(1, len(misses) // limit)
        for ev in misses[::stride][:limit]:
            t0 = _safe_float_or(ev.get("t_offset_ms"), 0.0)
            uid = _safe_int(ev.get("target_uid"), 0)
            meta = catalog.get(uid) or {}
            r_cm = _safe_float_or(meta.get("radius_cm"), 45.0)
            h_cm = _safe_float_or(meta.get("half_height_cm"), r_cm)
            ckind = _safe_int(meta.get("collider_kind"), 0)

            fa = _find_frame_at_ms_py(frames, max(0.0, t0 - 160.0))
            fb = _find_frame_at_ms_py(frames, t0)
            tgt_motion = "static"
            if fa and fb and uid in fa["targets"] and uid in fb["targets"]:
                pa, pb = fa["targets"][uid], fb["targets"][uid]
                dx, dy, dz = pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]
                spd_cm = math.sqrt(dx * dx + dy * dy + dz * dz) / 0.16
                if spd_cm >= 15.0:
                    tgt_motion = f"mov({spd_cm:.0f}cm/s,dY={dy:+.0f},dZ={dz:+.0f})"

            trace_steps: List[str] = []
            for dt in (-320.0, -160.0, -80.0, -40.0, -16.0, 0.0):
                tp = max(0.0, min(float(duration_ms), t0 + dt))
                fc = _find_frame_at_ms_py(frames, tp)
                fp = _find_frame_at_ms_py(frames, max(0.0, tp - 16.0))
                if fc and uid in fc["targets"]:
                    aspd = _angular_speed_py(fp, fc) if fp else 0.0
                    off = _project_ray_to_target_plane_py(fc["cam_pos"], fc["targets"][uid], fc["pitch_deg"], fc["yaw_deg"])
                    if off:
                        ur, vr, rn = _shape_r_norm_py(off[0], off[1], r_cm, h_cm, ckind)
                        trace_steps.append(f"{dt:.0f}ms:({ur:+.2f}R,{vr:+.2f}R|r={rn:.2f}|aspd={aspd:.0f}deg/s)")
                        continue
                trace_steps.append(f"{dt:.0f}ms:(off-view)")
            micro_replays.append(
                {
                    "t_s": round(t0 / 1000.0, 2),
                    "target_uid": uid,
                    "target_motion": tgt_motion,
                    "trajectory_350ms": " -> ".join(trace_steps),
                }
            )

    out: Dict[str, Any] = {
        "tier": tier_u,
        "is_beam_tracking_session": is_beam,
        "pacing_2s_windows": pacing_2s,
        "miss_micro_replays_350ms": micro_replays,
    }
    if is_beam:
        out["shot_events_note"] = "beam_tracking_use_integrity_check_totals"

    # 3. 若请求了 L3 或指定了 [start_sec, end_sec] 区间，附带紧凑 CSV 连续预投影轨迹流
    if (tier_u == "L3" or start_sec is not None or end_sec is not None) and frames:
        s_sec_val = _safe_float(start_sec, 0.0) if start_sec is not None else 0.0
        e_sec_val = _safe_float(end_sec, None) if end_sec is not None else None
        s_ms = max(0.0, min(float(duration_ms), (s_sec_val if s_sec_val is not None else 0.0) * 1000.0))
        e_ms = max(0.0, min(float(duration_ms), e_sec_val * 1000.0 if e_sec_val is not None else float(duration_ms)))
        if s_ms > e_ms:
            s_ms, e_ms = e_ms, s_ms
        # 指定短窗口(<=10s)时提供 125Hz 逐帧精度；整局 L3 提供 10Hz(100ms) 连续采样以节省 Token
        step = 8.0 if (e_ms - s_ms) <= 10_000.0 and (start_sec is not None or end_sec is not None) else 100.0
        csv_lines = ["t_s,pitch_deg,yaw_deg,aim_spd_deg_s,primary_uid,u_r,v_r,r_norm,on_target,alive_cnt"]
        t_cur = s_ms
        prev_f = _find_frame_at_ms_py(frames, s_ms)
        l3_rows = 0
        while t_cur <= e_ms + 1e-3 and l3_rows < MAX_REPLAY_L3_ROWS:
            fc = _find_frame_at_ms_py(frames, t_cur)
            if fc:
                aspd = _angular_speed_py(prev_f, fc) if prev_f else 0.0
                puid = fc["primary_uid"]
                tpos = fc["targets"].get(puid)
                meta = catalog.get(puid)
                if tpos and meta:
                    off = _project_ray_to_target_plane_py(fc["cam_pos"], tpos, fc["pitch_deg"], fc["yaw_deg"])
                    if off:
                        r_val = _safe_float_or(meta.get("radius_cm"), 45.0)
                        h_val = _safe_float_or(meta.get("half_height_cm"), r_val)
                        ur, vr, rn = _shape_r_norm_py(
                            off[0],
                            off[1],
                            r_val,
                            h_val,
                            _safe_int(meta.get("collider_kind"), 0),
                        )
                        u_s, v_s, r_s, on_s = f"{ur:+.2f}", f"{vr:+.2f}", f"{rn:.2f}", ("1" if rn <= 1.0 else "0")
                    else:
                        u_s, v_s, r_s, on_s = "NA", "NA", "NA", "0"
                else:
                    u_s, v_s, r_s, on_s = "NA", "NA", "NA", "0"
                csv_lines.append(
                    f"{t_cur/1000.0:.2f},{fc['pitch_deg']:+.2f},{fc['yaw_deg']:+.2f},{aspd:.1f},{puid},{u_s},{v_s},{r_s},{on_s},{len(fc['targets'])}"
                )
                prev_f = fc
            l3_rows += 1
            t_cur += step
        out["continuous_trajectory_csv"] = "\n".join(csv_lines)

    return out


_ISO_TS_RE = re.compile(
    r"^(\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2})(?::(\d{2})(?:\.(\d+))?)?(Z|[+-]\d{2}:\d{2})?$"
)


def _report_start_ms(ts: Any) -> Optional[int]:
    """与 Rust 录制起点一致；独立使用 MCP 时不加载本机游戏目录或 Coach 工作区。"""
    value = str(ts).strip()
    digits = value[:-1] if value.endswith("Z") else value
    if digits and digits.isascii() and digits.isdigit():
        epoch = int(digits)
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
    if tz == "Z":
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
    return (delta.days * 86400 + delta.seconds) * 1000 + delta.microseconds // 1000


def _valid_replay_timing(frames: Any, duration: Any) -> bool:
    """与桌面导出和本地简报一致，拒绝损坏的帧和没有帧证据的超长时间轴。"""
    if (type(duration) is not int or not 0 < duration <= MAX_REPLAY_DURATION_MS
            or not isinstance(frames, list) or len(frames) < 2):
        return False
    elapsed = 0
    for row in frames:
        if (not isinstance(row, list) or len(row) != 6
                or not all(type(x) is int for x in row[:4])
                or not 0 <= row[0] <= 65535
                or not isinstance(row[4], list) or not isinstance(row[5], list)):
            return False
        elapsed += row[0]
    return duration <= elapsed + 2000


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
    if not _is_safe_replay_filename(clean_name):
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
        replay_end_sec: 可选回放切片结束时间（秒）。若与 `replay_start_sec` 倒置会自动交换区间。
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

    # 支持直接传入 `*.replay.json` 侧车文件返回结构化侧车摘要与预投影回放剧本
    if "replay_version" in data and "frames" in data and "session_meta" not in data:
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

    meta = data.get("session_meta") or {}
    if not isinstance(meta, dict):
        meta = {}
    heatmap = data.get("accuracy_heatmap") or {}
    if not isinstance(heatmap, dict):
        heatmap = {}
    tracking = data.get("tracking_analysis") or {}
    if not isinstance(tracking, dict):
        tracking = {}
    # 低速无增益/未折返是占位零；有四分位时均值零才是观测。
    gain = _safe_float(tracking.get("velocity_gain_mean"))
    quartiles = tracking.get("velocity_gain_p25_p75")
    observed = (isinstance(quartiles, list) and len(quartiles) == 2
                and all(_safe_float(v) is not None for v in quartiles))
    if not tracking.get("applicable") or (gain == 0 and not observed):
        gain = None
    reversal = _safe_float_or(tracking.get("reversal_reaction_latency_ms_avg"))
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
    replay_summary_obj = _replay_summary(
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
    if can_reuse_embedded:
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
    return result


def _coach_module() -> Any:
    """从服务自带模板或部署在服务旁的 Coach 工作区加载共用实现。"""
    server_dir = Path(__file__).resolve().parent
    for directory in (server_dir / "assets" / "ai_coach_template", server_dir, server_dir / "output" / "ai coach"):
        if (directory / "ac_brief.py").is_file():
            if str(directory) not in sys.path:
                sys.path.insert(0, str(directory))
            import ac_brief
            return ac_brief
    raise FileNotFoundError("服务目录中找不到 AI Coach 的 ac_brief.py")


def _coach_workspace() -> Path:
    root = project_root()
    if (root / "output").is_dir() or (root / "assets" / "ai_coach_template").is_dir():
        return root / "output" / "ai coach"
    return Path.cwd()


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
        state = _coach_workspace() / "state" / "coach_state.json"
        return coach.write_kovaaks_playlist_and_prescription(
            playlist_name, diagnosis_focus, items, state_path=str(state),
            playlists_dirs=coach.resolve_kovaaks_playlists_dirs(),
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
    "按返回结果报告练习清单文件名与场景数。"
)

mcp: Any = None
if _ServerClass is not None:  # pragma: no cover - 需要安装 mcp 才能执行
    # mcp 1.x 的 FastMCP 与 2.x 的 MCPServer 均支持 `name + instructions` 构造与 `.tool()` 注册。
    mcp = _ServerClass("kovaaks-telemetry", instructions=SERVER_INSTRUCTIONS)
    mcp.tool()(read_telemetry_data)
    mcp.tool()(read_project_source)
    mcp.tool()(list_local_scenarios)
    mcp.tool()(write_training_prescription)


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
