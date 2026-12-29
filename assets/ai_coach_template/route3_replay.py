"""Route 3 侧车关键微距与连续轨迹文本渲染；不负责路径解析。"""
from __future__ import annotations

import math
from bisect import bisect_left, bisect_right
from typing import Any, Dict, List, Optional, Tuple

def _format_route3_replay_digest_lines(
    rep_data: Dict[str, Any], tier: str = "L2", is_beam: bool = False
) -> List[str]:
    """从已核对身份的回放数据提取节奏时间轴与空枪前 350ms 微距回放。"""
    tier_u = (tier or "L2").strip().upper()
    if tier_u == "L1":
        return []

    duration = rep_data.get("duration_ms")
    if type(duration) is not int or not 0 < duration <= 3_600_000:
        raise ValueError("无效的回放时长")

    catalog: Dict[int, Dict[str, Any]] = {}
    for m in rep_data.get("target_catalog") or []:
        if isinstance(m, dict) and m.get("target_uid") is not None:
            catalog[int(m["target_uid"])] = m

    cam_keys = sorted(
        [
            (int(k[0]), [float(k[1][0]), float(k[1][1]), float(k[1][2])])
            for k in (rep_data.get("cam_keys") or [])
            if isinstance(k, list) and len(k) == 2 and isinstance(k[1], list) and len(k[1]) >= 3
        ],
        key=lambda x: x[0],
    )
    if not cam_keys:
        orig = rep_data.get("cam_origin_cm") or [0, 0, 0]
        cam_keys = [(0, [float(orig[0]), float(orig[1]), float(orig[2])])]

    frames: List[Dict[str, Any]] = []
    alive: List[int] = []
    last_t = 0
    cam_idx = 0
    last_deltas: Dict[int, List[int]] = {}
    for row in rep_data.get("frames") or []:
        if (not isinstance(row, list) or len(row) != 6
                or not all(type(x) is int for x in row[:4])
                or not 0 <= row[0] <= 65535
                or not isinstance(row[4], list) or not isinstance(row[5], list)):
            raise ValueError("无效的回放帧")
        dt_ms, pitch_cd, yaw_cd, puid, alive_uids, moved = (
            int(row[0]),
            int(row[1]),
            int(row[2]),
            int(row[3]),
            row[4],
            row[5],
        )
        last_t += max(0, dt_ms)
        if isinstance(alive_uids, list) and alive_uids:
            alive = sorted(set(int(u) for u in alive_uids))
        if isinstance(moved, list):
            for md in moved:
                if isinstance(md, list) and len(md) >= 4:
                    last_deltas[int(md[0])] = [int(md[1]), int(md[2]), int(md[3])]
        while cam_idx + 1 < len(cam_keys) and cam_keys[cam_idx + 1][0] <= last_t:
            cam_idx += 1
        cpos = cam_keys[cam_idx][1]
        tgts: Dict[int, List[float]] = {}
        for uid in alive:
            anc = (catalog.get(uid) or {}).get("anchor_pos_cm") or [0, 0, 0]
            d = last_deltas.get(uid) or [0, 0, 0]
            tgts[uid] = [float(anc[0] + d[0]), float(anc[1] + d[1]), float(anc[2] + d[2])]
        frames.append(
            {
                "t_ms": last_t,
                "cam_pos": cpos,
                "pitch_deg": pitch_cd * 0.01,
                "yaw_deg": yaw_cd * 0.01,
                "primary_uid": puid,
                "targets": tgts,
            }
        )
    # 与 MCP 的 2 秒窗口对齐，避免用末帧填充异常过长的时间轴。
    if len(frames) < 2 or duration > last_t + 2000:
        raise ValueError("回放帧与声明时长不符")

    def _proj(cpos: List[float], tpos: List[float], p_deg: float, y_deg: float, meta: Dict[str, Any]) -> Optional[Tuple[float, float, float]]:
        rx, ry, rz = tpos[0] - cpos[0], tpos[1] - cpos[1], tpos[2] - cpos[2]
        dsq = rx * rx + ry * ry + rz * rz
        if not math.isfinite(dsq):
            raise ValueError("无效的回放坐标")
        if dsq < 1.0:
            return None
        dist = math.sqrt(dsq)
        td = [rx / dist, ry / dist, rz / dist]
        hz = math.sqrt(td[0] * td[0] + td[1] * td[1])
        pu = [-td[1] / hz, td[0] / hz, 0.0] if hz > 1e-4 else [0.0, 1.0, 0.0]
        pv = [-td[2] * pu[1], td[2] * pu[0], td[0] * pu[1] - td[1] * pu[0]]
        pr, yr = math.radians(p_deg), math.radians(y_deg)
        sp, cp, sy, cy = math.sin(pr), math.cos(pr), math.sin(yr), math.cos(yr)
        ray = [cp * cy, cp * sy, sp]
        ct = ray[0] * td[0] + ray[1] * td[1] + ray[2] * td[2]
        if ct <= 0.1:
            return None
        sc = dist / ct
        hx, hy, hz_v = ray[0] * sc - rx, ray[1] * sc - ry, ray[2] * sc - rz
        du = hx * pu[0] + hy * pu[1] + hz_v * pu[2]
        dv = hx * pv[0] + hy * pv[1] + hz_v * pv[2]
        r_cm = max(float(meta.get("radius_cm") or 45.0), 0.5)
        h_cm = max(float(meta.get("half_height_cm") or r_cm), 0.5)
        if not math.isfinite(r_cm) or not math.isfinite(h_cm):
            raise ValueError("无效的碰撞体尺寸")
        ck = int(meta.get("collider_kind") or 0)
        if ck == 2:
            rn = max(abs(du) / r_cm, abs(dv) / h_cm)
        elif ck == 1:
            dy_c = max(abs(dv) - max(h_cm - r_cm, 0.0), 0.0)
            rn = math.sqrt(du * du + dy_c * dy_c) / r_cm
        else:
            rn = math.sqrt(du * du + dv * dv) / r_cm
        return du / r_cm, dv / r_cm, rn

    def _aspd(f0: Dict[str, Any], f1: Dict[str, Any]) -> float:
        dt = float(f1["t_ms"]) - float(f0["t_ms"])
        if dt <= 0.5:
            return 0.0
        dp = float(f1["pitch_deg"]) - float(f0["pitch_deg"])
        dy = (float(f1["yaw_deg"]) - float(f0["yaw_deg"])) % 360.0
        if dy > 180.0:
            dy -= 360.0
        elif dy < -180.0:
            dy += 360.0
        dy_e = dy * math.cos(math.radians(float(f0["pitch_deg"])))
        return math.sqrt(dp * dp + dy_e * dy_e) / (dt * 0.001)

    def _at(tms: float) -> Dict[str, Any]:
        lo, hi = 0, len(frames) - 1
        while lo < hi:
            mid = (lo + hi + 1) // 2
            if frames[mid]["t_ms"] <= tms:
                lo = mid
            else:
                hi = mid - 1
        return frames[lo]

    events = rep_data.get("events") or []
    misses = []
    out_lines: List[str] = []
    if rep_data.get("is_truncated_window"):
        out_lines.append("  - 回放已截断，仅保留对局末段。以下时间从保留片段起点算起。")
    if is_beam:
        out_lines.append("  - 连续光束跟靶会话：逐发事件不记录，权威总命中/总开火请以 session_meta.integrity_check 为准。")

    # 与 MCP 一致：边界帧供相邻两窗取样，事件仅归入后一窗，末窗包含终点。
    step = 2000
    counts = [[0, 0, 0] for _ in range(0, duration, step)]
    for event in events:
        if not isinstance(event, dict):
            continue
        kind = event.get("event_kind")
        t = event.get("t_offset_ms")
        if type(t) is int and 0 <= t <= duration and type(kind) is int and 0 <= kind <= 2:
            counts[min(t // step, len(counts) - 1)][kind] += 1
            if kind == 0:
                misses.append(event)

    times = [f["t_ms"] for f in frames]
    out_lines.extend([
        "  - 回放节奏时间轴 (2s Window Pacing)：",
        "    ```csv",
        "    window_s,avg_spd_deg_s,peak_spd_deg_s,on_target_pct,valid_proj_samples,kills,hits,misses",
    ])
    for i, (miss_count, hits, kills) in enumerate(counts):
        start = i * step
        end = min(start + step, duration)
        lo, hi = bisect_left(times, start), bisect_right(times, end)
        speeds = []
        valid = on_target = 0
        for index in range(lo, hi, max(1, (hi - lo) // 40)):
            frame = frames[index]
            if index > lo:
                speeds.append(round(_aspd(frames[index - 1], frame), 1))
            uid = frame["primary_uid"]
            pos = frame["targets"].get(uid)
            if pos and uid in catalog:
                projection = _proj(frame["cam_pos"], pos, frame["pitch_deg"], frame["yaw_deg"], catalog[uid])
                if projection:
                    valid += 1
                    if round(projection[2], 3) <= 1.0:
                        on_target += 1
        avg = sum(speeds) / len(speeds) if speeds else 0.0
        peak = max(speeds, default=0.0)
        pct = f"{on_target * 100.0 / valid:.1f}" if valid else "NA"
        shots = "NA,NA" if is_beam else f"{hits},{miss_count}"
        out_lines.append(
            f"    {start/1000:.0f}-{end/1000:.0f}s,{avg:.1f},{peak:.1f},{pct},{valid},{kills},{shots}"
        )
    out_lines.append("    ```")

    if not is_beam and misses:
        stride = max(1, len(misses) // 10)
        picked = misses[::stride][:10]
        out_lines.append(f"  - 关键空枪前 350ms 靶面微距慢动作回放（抽样 {len(picked)}/{len(misses)} 发，-320ms -> -160ms -> -80ms -> -40ms -> -16ms -> 0ms）：")
        for idx, ev in enumerate(picked, 1):
            t0 = float(ev.get("t_offset_ms") or 0.0)
            uid = int(ev.get("target_uid") or 0)
            meta = catalog.get(uid) or {}
            steps = []
            for dt in (-320.0, -160.0, -80.0, -40.0, -16.0, 0.0):
                tp = max(0.0, t0 + dt)
                fc = _at(tp)
                fp = _at(max(0.0, tp - 16.0))
                tpos = fc["targets"].get(uid)
                if tpos:
                    pr = _proj(fc["cam_pos"], tpos, fc["pitch_deg"], fc["yaw_deg"], meta)
                    if pr:
                        steps.append(f"{dt:.0f}ms:({pr[0]:+.2f}R,{pr[1]:+.2f}R|r={pr[2]:.2f}|{_aspd(fp, fc):.0f}°/s)")
                        continue
                steps.append(f"{dt:.0f}ms:(off)")
            out_lines.append(f"    - Miss#{idx} @{t0/1000:.2f}s [tgt#{uid}]: " + " -> ".join(steps))

    if tier_u == "L3":
        dur_ms = int(rep_data.get("duration_ms") or frames[-1]["t_ms"])
        out_lines.append("  - 三档专属 · 10Hz (每 100ms) 连续预投影靶面轨迹流 (CSV):")
        out_lines.append("    ```csv")
        out_lines.append("    t_s,pitch_deg,yaw_deg,aim_spd_deg_s,primary_uid,u_r,v_r,r_norm,on_target")
        t_c = 0.0
        pf = frames[0]
        while t_c <= dur_ms:
            fc = _at(t_c)
            sp = _aspd(pf, fc)
            puid = fc["primary_uid"]
            tpos = fc["targets"].get(puid)
            meta = catalog.get(puid) or {}
            pr = _proj(fc["cam_pos"], tpos, fc["pitch_deg"], fc["yaw_deg"], meta) if tpos else None
            if pr:
                out_lines.append(f"    {t_c/1000:.1f},{fc['pitch_deg']:+.2f},{fc['yaw_deg']:+.2f},{sp:.1f},{puid},{pr[0]:+.2f},{pr[1]:+.2f},{pr[2]:.2f},{1 if pr[2]<=1.0 else 0}")
            else:
                out_lines.append(f"    {t_c/1000:.1f},{fc['pitch_deg']:+.2f},{fc['yaw_deg']:+.2f},{sp:.1f},{puid},NA,NA,NA,0")
            pf = fc
            t_c += 100.0
        out_lines.append("    ```")
    return out_lines
