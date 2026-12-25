"""MCP 回放解码、证据时钟约束及靶面投影；纯计算，不访问游戏或文件。"""
from __future__ import annotations

import math
from typing import Any, Dict, List, Optional, Tuple

#: 回放 2s 窗口最大数量（1800 * 2s = 1 小时，防止异常 duration_ms 导致挂死）
MAX_REPLAY_2S_WINDOWS = 1800
MAX_REPLAY_DURATION_MS = MAX_REPLAY_2S_WINDOWS * 2000
#: L3 / 切片连续轨迹最大输出行数（防止极端参数导致循环挂死）
MAX_REPLAY_L3_ROWS = 36000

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
