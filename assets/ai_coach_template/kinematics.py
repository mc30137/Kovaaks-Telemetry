#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""4-domain kinematic analysis engine for KovaaK's Raw Input + Stats + Perf.

Domains:
  - flicking: static clicking / precision flicks (calibrated against Aiming Cookie native_flicking.v1)
  - dynamic_clicking: moving-target single-click scenarios (Pasu, Bounce, Floating Heads, etc.)
  - target_switching: multi-hit kill + fast switch scenarios (Static Switching, kinTS, Pokeball, etc.)
  - continuous_tracking: sustained tracking & reactive tracking (Smoothsphere, Whisphere, B180T, Air, etc.)

Pure Python 3.8+ standard library.
"""
from __future__ import annotations

import math
import re
import statistics
from typing import Any, Dict, List, Optional, Tuple

ENGINE_VERSION = "aicoach_kinematics.v4"

_SWITCHING_KW = (
    "switch", "pokeball", "kints", "voxts", "patts", "devts",
    "psalmts", "beants", "waldts", "waldost", "controlts", "dotts",
    "driftts", "eddiets", "flyts",
)
_TRACKING_KW = (
    "smoothsphere", "whisphere", "controlsphere", "smoothbot", "b180t",
    "track", "air ", "leapstrafes", "preciseorb", "csu", "pgti", "pgt",
    "reactive", "sphere", "center", "cloverrawcontrol", "rawcontrol",
    "raw control", "ground", "aether", "frogtagon", "strafe",
)
_DYNAMIC_KW = (
    "pasu", "bounce", "floating", "popcorn", "skyclick", "arc",
    "b180", "moving",
)


def classify_domain(
    scenario_name: str,
    stats: Optional[Dict[str, Any]] = None,
    perf: Optional[Dict[str, Any]] = None,
    sce_info: Optional[Dict[str, Any]] = None,
) -> str:
    """Classify a KovaaK's scenario into one of the 4 aiming domains."""
    raw_name = scenario_name or ""
    sc = raw_name.lower()
    facts = (stats or {}).get("facts") or {}
    kills_rows = (stats or {}).get("kills_rows") or []
    kills = facts.get("kills") or 0
    hits = facts.get("hits") or 0
    misses = facts.get("misses") or 0
    shots = hits + misses
    fight_time = facts.get("fight_time_s") or 0.0
    overshots = facts.get("overshots") or 0

    if kills == 0 and shots > 80:
        return "continuous_tracking"

    if any(kw in sc for kw in _SWITCHING_KW) or bool(re.search(r"TS\b", raw_name)):
        return "target_switching"
    if any(kw in sc for kw in _TRACKING_KW):
        return "continuous_tracking"
    if any(kw in sc for kw in _DYNAMIC_KW):
        return "dynamic_clicking"

    ttks = [r.get("ttk_s") or 0.0 for r in kills_rows if r.get("ttk_s") is not None]
    med_ttk = statistics.median(ttks) if ttks else (facts.get("avg_ttk_s") or 0.0)
    shots_per_kill = (shots / kills) if kills > 0 else 0.0
    is_multi_hit = shots_per_kill >= 2.5 or overshots > 0 or (kills > 0 and fight_time > 8.0 and med_ttk > 0.05)

    if is_multi_hit:
        if fight_time > 0 and kills >= 20 and med_ttk < 0.75:
            return "target_switching"
        return "continuous_tracking"

    if sce_info and sce_info.get("primary_target"):
        pt = sce_info["primary_target"]
        htk = sce_info.get("hits_to_kill") or 1
        spd = pt.get("max_speed") or 0.0
        if htk >= 3:
            return "target_switching" if (kills >= 15 and med_ttk < 0.75) else "continuous_tracking"
        if spd > 0.0:
            return "dynamic_clicking"

    return "flicking"


def _quantile(sorted_vals: List[float], q: float) -> Optional[float]:
    n = len(sorted_vals)
    if n == 0:
        return None
    if n == 1:
        return float(sorted_vals[0])
    idx = q * (n - 1)
    lo = int(math.floor(idx))
    hi = min(n - 1, lo + 1)
    frac = idx - lo
    return sorted_vals[lo] + frac * (sorted_vals[hi] - sorted_vals[lo])


def _dist_summary(vals: List[float]) -> Optional[Dict[str, float]]:
    if not vals:
        return None
    s = sorted(float(v) for v in vals)
    return {
        "median": _quantile(s, 0.5),
        "p25": _quantile(s, 0.25),
        "p75": _quantile(s, 0.75),
        "p90": _quantile(s, 0.90),
        "min": s[0],
        "max": s[-1],
    }


def _sparc_from_1ms_speed(speeds: List[float], fs: float = 1000.0, fc: float = 20.0, amp_th: float = 0.05) -> Optional[float]:
    """Compute Spectral Arc Length (SPARC) via direct DFT up to cutoff fc Hz."""
    n = len(speeds)
    if n < 8:
        return None
    nfft = 1 << (n.bit_length() + 1)
    kmax = min(nfft // 2, int(math.ceil(fc * nfft / fs)) + 2)
    if kmax < 2:
        return 0.0
    mags = []
    two_pi_over_n = -2.0 * math.pi / nfft
    for k in range(kmax + 1):
        re = 0.0
        im = 0.0
        ang = two_pi_over_n * k
        for i, xn in enumerate(speeds):
            a = ang * i
            re += xn * math.cos(a)
            im += xn * math.sin(a)
        mags.append(math.hypot(re, im))
    mx = max(mags) if mags else 0.0
    if mx <= 0.0:
        return 0.0
    norm = [m / mx for m in mags]
    df_hz = fs / nfft
    above = [i for i in range(len(norm)) if i * df_hz <= fc and norm[i] >= amp_th]
    if not above or above[-1] <= 0:
        return 0.0
    end_i = above[-1]
    df_norm = df_hz / fc
    arc = 0.0
    for i in range(1, end_i + 1):
        arc += math.hypot(df_norm, norm[i] - norm[i - 1])
    return -arc


def _resample_speed_1ms(pts: List[Tuple[float, float, float]]) -> List[float]:
    """Build 1ms linearly interpolated speed profile from cumulative (t, x, y) points."""
    if len(pts) < 2:
        return []
    raw_t = [pts[0][0]]
    raw_s = [0.0]
    for a, b in zip(pts, pts[1:]):
        dt = max(b[0] - a[0], 1.0)
        d = math.hypot(b[1] - a[1], b[2] - a[2])
        sp = d / dt * 1000.0
        if b[0] <= raw_t[-1]:
            raw_s[-1] = sp
        else:
            raw_t.append(b[0])
            raw_s.append(sp)
    if len(raw_t) < 2:
        return []
    t0 = int(round(raw_t[0]))
    t1 = int(round(raw_t[-1]))
    if t1 <= t0:
        return []
    out: List[float] = []
    j = 0
    nr = len(raw_t)
    for tg in range(t0, t1):
        while j + 1 < nr and raw_t[j + 1] < tg:
            j += 1
        if tg <= raw_t[j] or j + 1 >= nr:
            out.append(raw_s[j])
        else:
            span = raw_t[j + 1] - raw_t[j]
            frac = (tg - raw_t[j]) / span if span > 0 else 0.0
            out.append(raw_s[j] + frac * (raw_s[j + 1] - raw_s[j]))
    return out


def _compute_segment_kinematics(seg: List[Tuple[float, int, int, int]]) -> Optional[Dict[str, Any]]:
    """Compute Aiming Cookie calibrated kinematics on a single movement segment."""
    if len(seg) < 2:
        return None
    # Cumulative path
    x = 0.0
    y = 0.0
    pts: List[Tuple[float, float, float]] = [(seg[0][0], 0.0, 0.0)]
    steps: List[Tuple[float, int, int, float]] = []
    for i in range(1, len(seg)):
        t_cur, dx, dy, _ = seg[i]
        t_prev = seg[i - 1][0]
        dt = max(t_cur - t_prev, 1.0)
        d = math.hypot(dx, dy)
        sp = d / dt * 1000.0
        x += dx
        y += dy
        pts.append((t_cur, x, y))
        steps.append((t_cur, dx, dy, sp))

    start_ms = pts[0][0]
    end_ms = pts[-1][0]
    dur = end_ms - start_ms
    if dur <= 0.0 or not steps:
        return None

    peak_idx = max(range(len(steps)), key=lambda i: steps[i][3])
    peak_ms = steps[peak_idx][0]
    peak_speed = steps[peak_idx][3]
    ttp = max(0.0, peak_ms - start_ms)
    decel_dur = max(0.0, end_ms - peak_ms)
    decel_frac = decel_dur / dur if dur > 0 else 0.0
    peak_pos_pct = (ttp / dur * 100.0) if dur > 0 else 0.0

    path_len = sum(math.hypot(s[1], s[2]) for s in steps)
    disp = math.hypot(pts[-1][1] - pts[0][1], pts[-1][2] - pts[0][2])
    eff = (disp / path_len) if path_len > 0 else 1.0

    # Reverse ratio: post-peak speed reaccelerations
    after_sp = [s[3] for s in steps[peak_idx:]]
    if len(after_sp) > 1:
        reacc = sum(1 for a, b in zip(after_sp, after_sp[1:]) if b > a)
        rev_ratio = reacc / (len(after_sp) - 1)
    else:
        rev_ratio = 0.0

    # Direction reverse ratio & corrective count along primary launch vector (start -> peak)
    dir_rev_ratio = 0.0
    corr_count = 0
    px = sum(s[1] for s in steps[: peak_idx + 1])
    py = sum(s[2] for s in steps[: peak_idx + 1])
    pdisp = math.hypot(px, py)
    if pdisp > 0 and path_len > 0:
        ux, uy = px / pdisp, py / pdisp
    elif disp > 0 and path_len > 0:
        ux = (pts[-1][1] - pts[0][1]) / disp
        uy = (pts[-1][2] - pts[0][2]) / disp
    else:
        ux = uy = 0.0

    if (ux != 0.0 or uy != 0.0) and path_len > 0:
        rev_len = 0.0
        in_neg = False
        for _t, dx, dy, _sp in steps:
            if dx == 0 and dy == 0:
                continue
            proj = dx * ux + dy * uy
            if proj < 0:
                rev_len += math.hypot(dx, dy)
                if not in_neg:
                    corr_count += 1
                    in_neg = True
            else:
                in_neg = False
        dir_rev_ratio = rev_len / path_len

    # Trough depth ratio: minimum speed between primary peak and last post-peak reacceleration
    if peak_speed > 0 and after_sp:
        last_up = 0
        for k in range(1, len(after_sp)):
            if after_sp[k] > after_sp[k - 1]:
                last_up = k
        sub = after_sp[: last_up + 1] if last_up > 0 else after_sp
        trough = min(sub) / peak_speed
    else:
        trough = 0.0

    sp_1ms = _resample_speed_1ms(pts)
    sparc = _sparc_from_1ms_speed(sp_1ms)

    return {
        "movement_duration_ms": dur,
        "time_to_peak_ms": ttp,
        "accel_duration_ms": ttp,
        "decel_duration_ms": decel_dur,
        "decel_frac": decel_frac,
        "peak_position_pct": peak_pos_pct,
        "peak_speed": peak_speed,
        "path_length": path_len,
        "displacement": disp,
        "path_efficiency": eff,
        "straightness": eff,
        "reverse_ratio": rev_ratio,
        "direction_reverse_ratio": dir_rev_ratio,
        "corrective_count": float(corr_count),
        "submovement_count": float(corr_count + 1),
        "trough_depth_ratio": trough,
        "submovement_overlap": trough,
        "sparc": sparc if sparc is not None else 0.0,
    }


def _collapse_same_ms(records: List[Tuple[float, int, int, int]]) -> List[Tuple[float, int, int, int]]:
    """Merge consecutive records sharing the exact same millisecond timestamp."""
    if not records:
        return []
    out: List[Tuple[float, int, int, int]] = [records[0]]
    for t, dx, dy, btn in records[1:]:
        pt, pdx, pdy, _pbtn = out[-1]
        if t <= pt:
            out[-1] = (pt, pdx + dx, pdy + dy, btn)
        else:
            out.append((t, dx, dy, btn))
    return out


def _global_trace_metrics(win_recs: List[Tuple[float, int, int, int]], duration_ms: float) -> Dict[str, float]:
    win_recs = _collapse_same_ms(win_recs)
    if len(win_recs) < 2:
        return {"path_length": 0.0, "mean_speed": 0.0, "mean_acceleration": 0.0}
    total_path = 0.0
    speeds: List[Tuple[float, float]] = []
    for a, b in zip(win_recs, win_recs[1:]):
        dt = max(b[0] - a[0], 1.0)
        d = math.hypot(b[1], b[2])
        total_path += d
        speeds.append((b[0], d / dt * 1000.0))
    span_s = max((win_recs[-1][0] - win_recs[0][0]) / 1000.0, duration_ms / 1000.0, 1.0)
    mean_sp = total_path / span_s
    mean_acc = ((speeds[-1][1] - speeds[0][1]) / span_s) if len(speeds) >= 2 else 0.0
    return {
        "path_length": total_path,
        "mean_speed": mean_sp,
        "mean_acceleration": mean_acc,
    }


def _match_clicks_to_kills(
    clicks_ms: List[float],
    kills_rows: List[Dict[str, Any]],
    tol_ms: float = 180.0,
) -> Tuple[List[bool], List[float]]:
    """Match each click timestamp to nearest unmatched kill row in Stats.csv."""
    kill_times = [r.get("rel_ms") for r in kills_rows if r.get("rel_ms") is not None]
    used = [False] * len(kill_times)
    is_hit: List[bool] = []
    for ct in clicks_ms:
        best_i = None
        best_d = tol_ms + 1.0
        for j, kt in enumerate(kill_times):
            if used[j]:
                continue
            diff = abs(ct - kt)
            if diff <= tol_ms and diff < best_d:
                best_d = diff
                best_i = j
        if best_i is not None:
            used[best_i] = True
            is_hit.append(True)
        else:
            is_hit.append(False)
    miss_times = [ct for ct, hit in zip(clicks_ms, is_hit) if not hit]
    return is_hit, miss_times


def _build_flick_events(
    records: List[Tuple[float, int, int, int]],
    duration_ms: float,
) -> Tuple[List[Dict[str, Any]], List[Tuple[float, int, int, int]]]:
    """Slice trace by LMB rising edges and compute Aiming Cookie flick events."""
    win_recs = _collapse_same_ms([r for r in records if 0.0 <= r[0] <= duration_ms + 50.0])
    if len(win_recs) < 2:
        return [], win_recs

    clicks: List[int] = []
    for i in range(1, len(win_recs)):
        if (win_recs[i - 1][3] & 1) == 0 and (win_recs[i][3] & 1) == 1:
            if win_recs[i][0] <= duration_ms + 20.0:
                clicks.append(i)

    flicks: List[Dict[str, Any]] = []
    prev_idx = 0
    for c_idx in clicks:
        raw_seg = win_recs[prev_idx : c_idx + 1]
        prev_idx = c_idx
        if len(raw_seg) < 2:
            continue
        click_t = raw_seg[-1][0]

        # Find first active movement sample inside slice
        nz_indices = [k for k in range(1, len(raw_seg)) if raw_seg[k][1] != 0 or raw_seg[k][2] != 0]
        if not nz_indices:
            continue
        first_nz = nz_indices[0]
        last_nz = nz_indices[-1]
        # Start right before first active sample (matches Aiming Cookie start_ms)
        start_idx = max(0, first_nz - 1)
        move_seg = raw_seg[start_idx : last_nz + 1]
        if len(move_seg) < 2:
            continue

        km = _compute_segment_kinematics(move_seg)
        if not km:
            continue
        start_ms = move_seg[0][0]
        end_ms = move_seg[-1][0]
        settle_dur = max(0.0, click_t - end_ms)
        km["settle_duration_ms"] = settle_dur

        # Compute pre-click 80ms mean speed (useful for dynamic clicking)
        pre80 = [s for s in raw_seg if click_t - 80.0 <= s[0] <= click_t]
        pre80_dist = sum(math.hypot(s[1], s[2]) for s in pre80[1:]) if len(pre80) > 1 else 0.0
        pre80_dt = max((pre80[-1][0] - pre80[0][0]) if len(pre80) > 1 else 80.0, 8.0)
        pre80_speed = pre80_dist / pre80_dt * 1000.0

        flick_num = len(flicks) + 1
        flicks.append({
            "id": f"flick:{flick_num}",
            "event_type": "flick",
            "start_ms": start_ms,
            "peak_ms": start_ms + km["time_to_peak_ms"],
            "end_ms": end_ms,
            "settle_end_ms": click_t,
            "pre_click_speed_80ms": pre80_speed,
            "metrics": km,
        })
    return flicks, win_recs


def analyze_flicking(
    records: List[Tuple[float, int, int, int]],
    stats: Optional[Dict[str, Any]],
    perf: Optional[Dict[str, Any]],
) -> Dict[str, Any]:
    """Compute calibrated flicking metrics and event clues."""
    duration_ms = float((stats or {}).get("duration_ms") or 60000)
    flicks, win_recs = _build_flick_events(records, duration_ms)
    glob_m = _global_trace_metrics(win_recs, duration_ms)

    metrics: Dict[str, Optional[float]] = {
        "path_length": glob_m["path_length"],
        "mean_speed": glob_m["mean_speed"],
        "mean_acceleration": glob_m["mean_acceleration"],
        "flick_count": float(len(flicks)),
    }
    distributions: Dict[str, Dict[str, float]] = {}

    per_flick_keys = [
        ("movement_duration_ms", "movement_duration_ms"),
        ("time_to_peak_ms", "time_to_peak_ms"),
        ("accel_duration_ms", "accel_duration_ms"),
        ("decel_duration_ms", "decel_duration_ms"),
        ("settle_duration_ms", "settle_duration_ms"),
        ("decel_frac", "decel_frac"),
        ("peak_position_pct", "peak_position_pct"),
        ("peak_speed", "peak_speed"),
        ("path_length", "flick_path_length"),
        ("displacement", "displacement"),
        ("path_efficiency", "path_efficiency"),
        ("straightness", "straightness"),
        ("reverse_ratio", "reverse_ratio"),
        ("direction_reverse_ratio", "direction_reverse_ratio"),
        ("corrective_count", "corrective_count"),
        ("submovement_count", "submovement_count"),
        ("trough_depth_ratio", "trough_depth_ratio"),
        ("submovement_overlap", "submovement_overlap"),
        ("sparc", "sparc"),
    ]
    for src_k, dst_k in per_flick_keys:
        vals = [f["metrics"][src_k] for f in flicks if src_k in f["metrics"] and f["metrics"][src_k] is not None]
        ds = _dist_summary(vals)
        if ds:
            metrics[dst_k] = ds["median"]
            distributions[dst_k] = ds
        else:
            metrics[dst_k] = None

    # Exact hit vs miss matching when Stats.csv kills_rows are available
    kills_rows = (stats or {}).get("kills_rows") or []
    perf_events = (perf or {}).get("events") or []
    click_times = [f["settle_end_ms"] for f in flicks]
    hit_flags, exact_miss_times = _match_clicks_to_kills(click_times, kills_rows) if kills_rows else ([], [])
    for f, is_hit in zip(flicks, hit_flags):
        f["is_hit"] = is_hit

    # Fallback miss times from .perf shotsMissed if kill matching unavailable
    perf_miss_times = [
        float(e["relative_ms"])
        for e in perf_events
        if e.get("payload_type") == "shotsMissed" and e.get("relative_ms") is not None
    ]

    durs = [f["metrics"]["movement_duration_ms"] for f in flicks]
    med_dur = statistics.median(durs) if durs else 0.0
    slow = sorted(flicks, key=lambda f: -f["metrics"]["movement_duration_ms"])[:3]
    corr = sorted(flicks, key=lambda f: (-f["metrics"]["corrective_count"], -f["metrics"]["movement_duration_ms"]))[:3]
    eff = sorted(flicks, key=lambda f: f["metrics"]["path_efficiency"])[:3]

    miss_in_slow_corr = 0
    if hit_flags:
        for f in flicks:
            if not f.get("is_hit") and f["metrics"]["movement_duration_ms"] > med_dur and f["metrics"]["corrective_count"] >= 2:
                miss_in_slow_corr += 1
        miss_list = exact_miss_times
        miss_exact = True
    else:
        for t in perf_miss_times:
            for f in flicks:
                if f["start_ms"] <= t <= f["settle_end_ms"]:
                    if f["metrics"]["movement_duration_ms"] > med_dur and f["metrics"]["corrective_count"] >= 2:
                        miss_in_slow_corr += 1
                    break
        miss_list = perf_miss_times
        miss_exact = False

    hit_durs = [f["metrics"]["movement_duration_ms"] for f in flicks if f.get("is_hit") is True]
    miss_durs = [f["metrics"]["movement_duration_ms"] for f in flicks if f.get("is_hit") is False]
    hit_corr = [f["metrics"]["corrective_count"] for f in flicks if f.get("is_hit") is True]
    miss_corr = [f["metrics"]["corrective_count"] for f in flicks if f.get("is_hit") is False]

    events_summary = {
        "flick_count": len(flicks),
        "median_duration_ms": med_dur,
        "over_700ms_count": sum(1 for d in durs if d > 700.0),
        "slowest": slow,
        "most_corrective": corr,
        "lowest_efficiency": eff,
        "miss_times_ms": miss_list,
        "miss_times_exact": miss_exact,
        "miss_in_slow_corr": miss_in_slow_corr,
        "hit_median_dur_ms": statistics.median(hit_durs) if hit_durs else None,
        "miss_median_dur_ms": statistics.median(miss_durs) if miss_durs else None,
        "hit_median_corr": statistics.median(hit_corr) if hit_corr else None,
        "miss_median_corr": statistics.median(miss_corr) if miss_corr else None,
        "flicks": flicks,
    }
    return {
        "domain": "flicking",
        "metrics": metrics,
        "distributions": distributions,
        "events_summary": events_summary,
    }


def analyze_dynamic_clicking(
    records: List[Tuple[float, int, int, int]],
    stats: Optional[Dict[str, Any]],
    perf: Optional[Dict[str, Any]],
) -> Dict[str, Any]:
    """Dynamic clicking (Pasu, Floating Heads, Bounce): flick kinematics + tracking-into-click."""
    res = analyze_flicking(records, stats, perf)
    res["domain"] = "dynamic_clicking"
    flicks = res["events_summary"]["flicks"]
    metrics = res["metrics"]
    dists = res["distributions"]

    pre_speeds = [f["pre_click_speed_80ms"] for f in flicks]
    if pre_speeds:
        ds = _dist_summary(pre_speeds)
        metrics["pre_click_speed_80ms"] = ds["median"]
        dists["pre_click_speed_80ms"] = ds
        metrics["click_on_move_ratio"] = sum(1 for s in pre_speeds if s > 300.0) / len(pre_speeds)
    else:
        metrics["pre_click_speed_80ms"] = None
        metrics["click_on_move_ratio"] = None

    click_times = [f["settle_end_ms"] for f in flicks]
    intervals = [b - a for a, b in zip(click_times, click_times[1:]) if b > a]
    if len(intervals) >= 3 and statistics.mean(intervals) > 0:
        metrics["inter_click_cv"] = statistics.stdev(intervals) / statistics.mean(intervals)
    else:
        metrics["inter_click_cv"] = None

    # Hit vs Miss pre-click speed & consecutive miss streak
    hit_pre = [f["pre_click_speed_80ms"] for f in flicks if f.get("is_hit") is True]
    miss_pre = [f["pre_click_speed_80ms"] for f in flicks if f.get("is_hit") is False]
    streak = max_streak = 0
    for f in flicks:
        if f.get("is_hit") is False:
            streak += 1
            max_streak = max(max_streak, streak)
        else:
            streak = 0

    res["events_summary"]["hit_pre_click_speed"] = statistics.median(hit_pre) if hit_pre else None
    res["events_summary"]["miss_pre_click_speed"] = statistics.median(miss_pre) if miss_pre else None
    res["events_summary"]["miss_streak_max"] = max_streak
    return res


def analyze_target_switching(
    records: List[Tuple[float, int, int, int]],
    stats: Optional[Dict[str, Any]],
    perf: Optional[Dict[str, Any]],
) -> Dict[str, Any]:
    """Target Switching (Static Switching, kinTS, Pokeball): segment each kill into Switch + Hold."""
    duration_ms = float((stats or {}).get("duration_ms") or 60000)
    win_recs = _collapse_same_ms([r for r in records if 0.0 <= r[0] <= duration_ms + 50.0])
    glob_m = _global_trace_metrics(win_recs, duration_ms)
    kills_rows = (stats or {}).get("kills_rows") or []
    facts = (stats or {}).get("facts") or {}

    switches: List[Dict[str, Any]] = []
    holds: List[Dict[str, Any]] = []
    prev_kill_ms = 0.0
    idx_ptr = 0
    nr = len(win_recs)

    for row in kills_rows:
        k_ms = row.get("rel_ms")
        if k_ms is None:
            continue
        ttk_ms = (row.get("ttk_s") or 0.0) * 1000.0
        hold_start = max(prev_kill_ms, k_ms - ttk_ms)

        # Advance ptr to prev_kill_ms
        while idx_ptr < nr and win_recs[idx_ptr][0] < prev_kill_ms:
            idx_ptr += 1

        sw_seg = [r for r in win_recs if prev_kill_ms <= r[0] <= hold_start]
        if len(sw_seg) >= 3 and (hold_start - prev_kill_ms) >= 20.0:
            km = _compute_segment_kinematics(sw_seg)
            if km:
                switches.append({
                    "kill_num": row.get("kill_num"),
                    "start_ms": prev_kill_ms,
                    "end_ms": hold_start,
                    "metrics": km,
                })

        hd_seg = [r for r in win_recs if hold_start <= r[0] <= k_ms]
        hd_path = sum(math.hypot(r[1], r[2]) for r in hd_seg[1:]) if len(hd_seg) > 1 else 0.0
        hd_dt_s = max((k_ms - hold_start) / 1000.0, 0.01)
        # Count direction reversals along dominant movement during hold
        hd_rev = 0
        if len(hd_seg) > 2:
            vx_prev = hd_seg[1][1]
            for r in hd_seg[2:]:
                if r[1] != 0:
                    if vx_prev != 0 and (r[1] * vx_prev < 0):
                        hd_rev += 1
                    vx_prev = r[1]

        holds.append({
            "kill_num": row.get("kill_num"),
            "start_ms": hold_start,
            "end_ms": k_ms,
            "ttk_ms": ttk_ms,
            "accuracy": (row.get("accuracy") or 0.0) * 100.0,
            "shots": row.get("shots") or 0,
            "hits": row.get("hits") or 0,
            "overshots": row.get("overshots") or 0,
            "hold_speed": hd_path / hd_dt_s,
            "hold_reversals": hd_rev,
        })
        prev_kill_ms = k_ms

    hits = facts.get("hits") or 0
    misses = facts.get("misses") or 0
    shots = hits + misses
    overshots_tot = facts.get("overshots") or 0
    fight_time_s = facts.get("fight_time_s") or 0.0
    dur_s = duration_ms / 1000.0

    metrics: Dict[str, Optional[float]] = {
        "path_length": glob_m["path_length"],
        "mean_speed": glob_m["mean_speed"],
        "switch_count": float(len(switches)),
        "fight_time_ratio": (fight_time_s / dur_s) if dur_s > 0 else None,
        "overshot_ratio": (overshots_tot / shots) if shots > 0 else 0.0,
        "overshots_per_kill": (overshots_tot / len(kills_rows)) if kills_rows else 0.0,
    }
    dists: Dict[str, Dict[str, float]] = {}

    sw_map = [
        ("movement_duration_ms", "switch_duration_ms"),
        ("peak_speed", "switch_peak_speed"),
        ("path_efficiency", "switch_path_efficiency"),
        ("decel_frac", "switch_decel_frac"),
        ("reverse_ratio", "switch_reverse_ratio"),
        ("corrective_count", "switch_corrective_count"),
        ("displacement", "switch_displacement"),
        ("sparc", "switch_sparc"),
    ]
    for src_k, dst_k in sw_map:
        vals = [s["metrics"][src_k] for s in switches if src_k in s["metrics"]]
        ds = _dist_summary(vals)
        if ds:
            metrics[dst_k] = ds["median"]
            dists[dst_k] = ds
        else:
            metrics[dst_k] = None

    hold_map = [
        ("ttk_ms", "hold_ttk_ms"),
        ("accuracy", "hold_accuracy"),
        ("hold_speed", "hold_mean_speed"),
        ("hold_reversals", "hold_reversals_per_kill"),
    ]
    for src_k, dst_k in hold_map:
        vals = [float(h[src_k]) for h in holds if h.get(src_k) is not None]
        ds = _dist_summary(vals)
        if ds:
            metrics[dst_k] = ds["median"]
            dists[dst_k] = ds
        else:
            metrics[dst_k] = None

    slow_switches = sorted(switches, key=lambda s: -s["metrics"]["movement_duration_ms"])[:3]
    long_holds = sorted(holds, key=lambda h: -h["ttk_ms"])[:3]
    worst_overshots = sorted([h for h in holds if h["overshots"] > 0], key=lambda h: -h["overshots"])[:3]

    events_summary = {
        "switch_count": len(switches),
        "hold_count": len(holds),
        "slowest_switches": slow_switches,
        "longest_holds": long_holds,
        "worst_overshots": worst_overshots,
    }
    return {
        "domain": "target_switching",
        "metrics": metrics,
        "distributions": dists,
        "events_summary": events_summary,
    }


def _smoothed_velocity_series(
    win_recs: List[Tuple[float, int, int, int]],
    window_ms: float = 16.0,
) -> Tuple[List[float], List[float], List[float]]:
    """Compute smoothed (t_ms, speed_counts_s, vx_counts_s) series over sliding window."""
    if len(win_recs) < 2:
        return [], [], []
    # Build cumulative (t, x, y)
    x = y = 0.0
    pts = [(win_recs[0][0], 0.0, 0.0)]
    for t, dx, dy, _ in win_recs[1:]:
        x += dx
        y += dy
        pts.append((t, x, y))

    ts: List[float] = []
    sp: List[float] = []
    vx: List[float] = []
    j = 0
    n = len(pts)
    for i in range(n):
        while j + 1 < n and pts[j + 1][0] - pts[i][0] <= window_ms:
            j += 1
        dt = pts[j][0] - pts[i][0]
        if dt >= 6.0:
            dx = pts[j][1] - pts[i][1]
            dy = pts[j][2] - pts[i][2]
            ts.append((pts[i][0] + pts[j][0]) * 0.5)
            sp.append(math.hypot(dx, dy) / dt * 1000.0)
            vx.append(dx / dt * 1000.0)
    return ts, sp, vx


def analyze_continuous_tracking(
    records: List[Tuple[float, int, int, int]],
    stats: Optional[Dict[str, Any]],
    perf: Optional[Dict[str, Any]],
    perf_timeline_fn=None,
) -> Dict[str, Any]:
    """Continuous & reactive tracking (Smoothsphere, Whisphere, B180T, Air, Controlsphere)."""
    duration_ms = float((stats or {}).get("duration_ms") or 60000)
    duration_s = max(1, int(round(duration_ms / 1000.0)))
    win_recs = _collapse_same_ms([r for r in records if 0.0 <= r[0] <= duration_ms + 50.0])
    glob_m = _global_trace_metrics(win_recs, duration_ms)

    ts16, sp16, _ = _smoothed_velocity_series(win_recs, window_ms=16.0)
    ts24, _, vx24 = _smoothed_velocity_series(win_recs, window_ms=24.0)

    active_sp = [s for s in sp16 if s > 50.0]
    med_sp = statistics.median(active_sp) if active_sp else 0.0
    p90_sp = _quantile(sorted(active_sp), 0.90) if active_sp else 0.0
    sp_cv = (statistics.stdev(active_sp) / statistics.mean(active_sp)) if (len(active_sp) > 3 and statistics.mean(active_sp) > 0) else 0.0

    # Micro-jitter: acceleration sign reversals among consecutive 16ms speed points
    if len(sp16) >= 4:
        diffs = [b - a for a, b in zip(sp16, sp16[1:])]
        flips = sum(1 for a, b in zip(diffs, diffs[1:]) if a * b < 0)
        jitter_ratio = flips / max(1, len(diffs) - 1)
    else:
        jitter_ratio = 0.0

    # SPARC over 2-second chunks
    sparc_vals: List[float] = []
    for sec0 in range(0, duration_s, 2):
        seg = [r for r in win_recs if sec0 * 1000.0 <= r[0] <= (sec0 + 2) * 1000.0]
        if len(seg) >= 16:
            x = y = 0.0
            pts = [(seg[0][0], 0.0, 0.0)]
            for t, dx, dy, _ in seg[1:]:
                x += dx
                y += dy
                pts.append((t, x, y))
            s_1ms = _resample_speed_1ms(pts)
            sv = _sparc_from_1ms_speed(s_1ms)
            if sv is not None:
                sparc_vals.append(sv)
    sparc_med = statistics.median(sparc_vals) if sparc_vals else None

    # Significant X-axis reversals (sustained opposite direction >= 30ms & >= 15 counts)
    reversals: List[Dict[str, Any]] = []
    if len(ts24) >= 10:
        cur_dir = 0
        last_dir_t = ts24[0]
        disp_since = 0.0
        opp_start_t = None
        opp_disp = 0.0
        opp_dir = 0
        for i in range(1, len(ts24)):
            dt_s = max(ts24[i] - ts24[i - 1], 1.0) / 1000.0
            v = vx24[i]
            if cur_dir == 0:
                if abs(v) > 80.0:
                    cur_dir = 1 if v > 0 else -1
                continue
            if v * cur_dir < -80.0:
                if opp_start_t is None:
                    opp_start_t = ts24[i]
                    opp_disp = abs(v) * dt_s
                    opp_dir = 1 if v > 0 else -1
                else:
                    opp_disp += abs(v) * dt_s
                if (ts24[i] - opp_start_t) >= 30.0 and opp_disp >= 15.0:
                    # Confirmed turnaround! Measure dwell & post-reversal peak speed
                    rev_t = (last_dir_t + opp_start_t) * 0.5
                    # Dwell: samples near rev_t where |vx| < 0.2 * median(|vx|)
                    med_vx = statistics.median([abs(z) for z in vx24 if abs(z) > 30.0] or [100.0])
                    dwell_pts = [
                        ts24[k] for k in range(len(ts24))
                        if rev_t - 150.0 <= ts24[k] <= rev_t + 150.0 and abs(vx24[k]) < 0.2 * med_vx
                    ]
                    dwell_ms = (dwell_pts[-1] - dwell_pts[0]) if len(dwell_pts) >= 2 else 0.0
                    post_sp = [sp16[k] for k in range(len(ts16)) if rev_t <= ts16[k] <= rev_t + 150.0]
                    post_ratio = (max(post_sp) / med_sp) if (post_sp and med_sp > 0) else 1.0
                    reversals.append({
                        "t_ms": rev_t,
                        "dwell_ms": dwell_ms,
                        "post_speed_ratio": post_ratio,
                    })
                    cur_dir = opp_dir
                    opp_start_t = None
                    opp_disp = 0.0
            else:
                last_dir_t = ts24[i]
                opp_start_t = None
                opp_disp = 0.0

    # Left vs Right velocity symmetry
    left_v = [-v for v in vx24 if v < -60.0]
    right_v = [v for v in vx24 if v > 60.0]
    lr_ratio = (statistics.mean(left_v) / statistics.mean(right_v)) if (left_v and right_v and statistics.mean(right_v) > 0) else None

    dwell_list = [r["dwell_ms"] for r in reversals]
    post_list = [r["post_speed_ratio"] for r in reversals]

    facts = (stats or {}).get("facts") or {}
    hits = facts.get("hits") or 0
    misses = facts.get("misses") or 0
    shots = hits + misses
    overshots = facts.get("overshots") or 0
    kills = facts.get("kills") or 0

    metrics: Dict[str, Optional[float]] = {
        "path_length": glob_m["path_length"],
        "mean_speed": glob_m["mean_speed"],
        "p90_speed": p90_sp,
        "speed_cv": sp_cv,
        "sparc": sparc_med,
        "micro_jitter_ratio": jitter_ratio,
        "x_reversals_per_min": len(reversals) * (60.0 / max(duration_s, 1)),
        "turnaround_dwell_ms": statistics.median(dwell_list) if dwell_list else 0.0,
        "post_reversal_speed_ratio": statistics.median(post_list) if post_list else 1.0,
        "lr_speed_ratio": lr_ratio,
        "overshot_ratio": (overshots / shots) if shots > 0 else 0.0,
    }
    dists: Dict[str, Dict[str, float]] = {}
    for k, vals in (("sparc", sparc_vals), ("turnaround_dwell_ms", dwell_list), ("post_reversal_speed_ratio", post_list)):
        ds = _dist_summary(vals)
        if ds:
            dists[k] = ds

    # Perf per-second timeline analysis
    perf_events = (perf or {}).get("events") or []
    tl = perf_timeline_fn(perf_events, duration_s=duration_s) if (perf_timeline_fn and perf_events) else []
    blocks_10s = []
    for b0 in range(0, duration_s, 10):
        sub = [b for b in tl if b0 <= b["sec"] < b0 + 10]
        sf = sum(b["shots_fired"] for b in sub)
        sh = sum(b["shots_hit"] for b in sub)
        blocks_10s.append({
            "label": f"{b0}-{min(duration_s, b0+10)}s",
            "shots": sf,
            "hits": sh,
            "acc": (sh / sf * 100.0) if sf > 0 else None,
        })

    # Per-second speed + reversals + accuracy join
    sec_details = []
    for b in tl:
        if b["shots_fired"] < 3:
            continue
        s0, s1 = b["sec"] * 1000.0, (b["sec"] + 1) * 1000.0
        sps = [sp16[k] for k in range(len(ts16)) if s0 <= ts16[k] < s1]
        revs = sum(1 for r in reversals if s0 <= r["t_ms"] < s1)
        sec_details.append({
            "sec": b["sec"],
            "acc": (b["accuracy"] or 0.0) * 100.0,
            "hits": b["shots_hit"],
            "shots": b["shots_fired"],
            "mean_speed": statistics.mean(sps) if sps else 0.0,
            "reversals": revs,
        })

    worst_secs = sorted(sec_details, key=lambda d: d["acc"])[:3]
    hi_vs_lo = None
    if len(sec_details) >= 8:
        by_acc = sorted(sec_details, key=lambda d: d["acc"])
        q = max(2, len(by_acc) // 4)
        lo_s = by_acc[:q]
        hi_s = by_acc[-q:]
        hi_vs_lo = {
            "hi_acc": statistics.mean(d["acc"] for d in hi_s),
            "lo_acc": statistics.mean(d["acc"] for d in lo_s),
            "hi_speed": statistics.mean(d["mean_speed"] for d in hi_s),
            "lo_speed": statistics.mean(d["mean_speed"] for d in lo_s),
            "hi_revs": statistics.mean(d["reversals"] for d in hi_s),
            "lo_revs": statistics.mean(d["reversals"] for d in lo_s),
        }

    events_summary = {
        "kills": kills,
        "reversals_count": len(reversals),
        "blocks_10s": blocks_10s,
        "worst_seconds": worst_secs,
        "hi_vs_lo": hi_vs_lo,
    }
    return {
        "domain": "continuous_tracking",
        "metrics": metrics,
        "distributions": dists,
        "events_summary": events_summary,
    }


def analyze_spm_curve(
    perf_events: List[Dict[str, Any]],
    perf_timeline_fn,
    duration_s: int = 60,
) -> Optional[Dict[str, Any]]:
    """Compute KovaaK's per-minute score (SPM) & cumulative accuracy curves."""
    if not perf_events or not perf_timeline_fn:
        return None
    dur_s = max(1, int(duration_s))
    tl = perf_timeline_fn(perf_events, duration_s=dur_s)
    if not tl:
        return None

    cum_score = 0.0
    cum_hits = 0
    cum_shots = 0
    sec_points: List[Dict[str, Any]] = []
    neg_score_secs: List[Tuple[int, float]] = []

    for b in tl:
        t_s = b["sec"] + 1
        delta_sc = float(b.get("score") or 0.0)
        cum_score += delta_sc
        cum_hits += int(b.get("shots_hit") or 0)
        cum_shots += int(b.get("shots_fired") or 0)
        cum_spm = cum_score * 60.0 / t_s
        cum_acc = (cum_hits / cum_shots * 100.0) if cum_shots > 0 else None
        sec_points.append({
            "t_s": t_s,
            "cum_score": cum_score,
            "cum_spm": cum_spm,
            "cum_acc": cum_acc,
            "sec_score": delta_sc,
            "shots": int(b.get("shots_fired") or 0),
            "hits": int(b.get("shots_hit") or 0),
        })
        if delta_sc < -0.5:
            neg_score_secs.append((t_s, delta_sc))

    if not sec_points or cum_score == 0.0:
        return None

    spm_final = sec_points[-1]["cum_spm"]
    post_cold = [p for p in sec_points if p["t_s"] >= 6] or sec_points
    pk_pt = max(post_cold, key=lambda p: p["cum_spm"])
    spm_peak = pk_pt["cum_spm"]
    spm_peak_s = pk_pt["t_s"]
    spm_peak_drop_pct = ((spm_final - spm_peak) / abs(spm_peak) * 100.0) if abs(spm_peak) > 1e-9 else 0.0

    half_s = max(1, dur_s // 2)
    h1_score = sec_points[half_s - 1]["cum_score"]
    h2_score = sec_points[-1]["cum_score"] - h1_score
    h2_len = max(1, dur_s - half_s)
    spm_first_half = h1_score * 60.0 / half_s
    spm_second_half = h2_score * 60.0 / h2_len
    spm_half_change_pct = (
        ((spm_second_half - spm_first_half) / abs(spm_first_half) * 100.0)
        if abs(spm_first_half) > 1e-9 else 0.0
    )

    # 10s interval blocks
    blocks_10s: List[Dict[str, Any]] = []
    prev_cum_sc = 0.0
    for b0 in range(0, dur_s, 10):
        b1 = min(dur_s, b0 + 10)
        sub = [p for p in sec_points if b0 < p["t_s"] <= b1]
        if not sub:
            continue
        end_p = sub[-1]
        blk_len = b1 - b0
        blk_sc = end_p["cum_score"] - prev_cum_sc
        prev_cum_sc = end_p["cum_score"]
        blk_spm = blk_sc * 60.0 / max(1, blk_len)
        blk_shots = sum(p["shots"] for p in sub)
        blk_hits = sum(p["hits"] for p in sub)
        blk_acc = (blk_hits / blk_shots * 100.0) if blk_shots > 0 else None
        neg_cnt = sum(1 for p in sub if p["sec_score"] < -0.5)
        blocks_10s.append({
            "label": f"{b0}-{b1}s",
            "t_mid": (b0 + b1) * 0.5,
            "cum_spm": end_p["cum_spm"],
            "block_spm": blk_spm,
            "cum_acc": end_p["cum_acc"],
            "block_acc": blk_acc,
            "block_score": blk_sc,
            "neg_secs": neg_cnt,
        })

    worst_block = min(blocks_10s, key=lambda b: b["block_spm"]) if blocks_10s else None
    # 6-second ticks matching KovaaK's Performance Graph X-axis
    tick_ts = list(range(6, dur_s + 1, 6))
    if not tick_ts or tick_ts[-1] != dur_s:
        tick_ts.append(dur_s)
    pt_by_t = {p["t_s"]: p for p in sec_points}
    curve_samples = [
        (t_s, pt_by_t[t_s]["cum_spm"], pt_by_t[t_s]["cum_acc"])
        for t_s in tick_ts if t_s in pt_by_t
    ]

    return {
        "duration_s": dur_s,
        "spm_final": spm_final,
        "spm_peak": spm_peak,
        "spm_peak_s": spm_peak_s,
        "spm_peak_drop_pct": spm_peak_drop_pct,
        "spm_first_half": spm_first_half,
        "spm_second_half": spm_second_half,
        "spm_half_change_pct": spm_half_change_pct,
        "blocks_10s": blocks_10s,
        "curve_samples": curve_samples,
        "worst_block": worst_block,
        "neg_score_secs": neg_score_secs,
    }


def generate_observations(
    domain: str,
    metrics: Dict[str, Optional[float]],
    baseline: Dict[str, float],
    events_summary: Dict[str, Any],
    spm_curve: Optional[Dict[str, Any]] = None,
) -> List[Dict[str, Any]]:
    """Generate conservative [info] observations matching Aiming Cookie style."""
    obs: List[Dict[str, Any]] = []

    def rel_dev(k: str) -> Optional[float]:
        v = metrics.get(k)
        b = baseline.get(k)
        if v is None or b is None or abs(b) < 1e-9:
            return None
        return (v - b) / abs(b)

    if domain in ("flicking", "dynamic_clicking"):
        if (metrics.get("decel_frac") or 0) > 0.65:
            anchors = [f["end_ms"] for f in (events_summary.get("slowest") or [])[:3]]
            obs.append({
                "severity": "info",
                "meaning": "速度峰值后用了较长时间完成减速",
                "signal": "decel_frac high",
                "refs": ["decel_frac"],
                "anchors_ms": anchors,
            })
        if (metrics.get("reverse_ratio") or 0) > 0.28 or (rel_dev("corrective_count") or 0) > 0.25:
            anchors = [f["end_ms"] for f in (events_summary.get("most_corrective") or [])[:3]]
            obs.append({
                "severity": "info",
                "meaning": "移动收尾时出现了较多反向修正",
                "signal": "reverse_ratio / corrective_count high",
                "refs": ["reverse_ratio", "corrective_count"],
                "anchors_ms": anchors,
            })
        on_move = metrics.get("click_on_move_ratio")
        if domain == "dynamic_clicking" and on_move is not None and on_move < 0.35:
            obs.append({
                "severity": "info",
                "meaning": "点击前鼠标速度超过 300 counts/s 的比例低于 35%，可结合命中率检查停稳节奏",
                "signal": "click_on_move_ratio low",
                "refs": ["click_on_move_ratio", "pre_click_speed_80ms"],
                "anchors_ms": (events_summary.get("miss_times_ms") or [])[:3],
            })
    elif domain == "target_switching":
        if (metrics.get("overshot_ratio") or 0) > 0.30 or (rel_dev("overshot_ratio") or 0) > 0.10:
            anchors = [h["end_ms"] for h in (events_summary.get("worst_overshots") or [])[:3]]
            obs.append({
                "severity": "info",
                "meaning": "击杀阶段存在明显过射（击杀后多余开火占比偏高）",
                "signal": "overshot_ratio elevated",
                "refs": ["overshot_ratio", "overshots_per_kill"],
                "anchors_ms": anchors,
            })
        if (rel_dev("switch_duration_ms") or 0) > 0.08:
            anchors = [s["end_ms"] for s in (events_summary.get("slowest_switches") or [])[:3]]
            obs.append({
                "severity": "info",
                "meaning": "本局转火位移阶段耗时高于历史中位数",
                "signal": "switch_duration_ms slower than baseline",
                "refs": ["switch_duration_ms", "switch_path_efficiency"],
                "anchors_ms": anchors,
            })
    elif domain == "continuous_tracking":
        worst = events_summary.get("worst_seconds") or []
        anchors = [w["sec"] * 1000.0 + 500.0 for w in worst[:3]]
        if (metrics.get("post_reversal_speed_ratio") or 1.0) > 1.35:
            obs.append({
                "severity": "info",
                "meaning": "鼠标换向后 150ms 内峰值速度相对活跃时段中位速度较高；仅凭鼠标轨迹无法判断目标何时换向或是否过冲",
                "signal": "post_reversal_speed_ratio elevated",
                "refs": ["post_reversal_speed_ratio", "turnaround_dwell_ms"],
                "anchors_ms": anchors,
            })
        if (rel_dev("micro_jitter_ratio") or 0) > 0.10 or (rel_dev("speed_cv") or 0) > 0.10:
            obs.append({
                "severity": "info",
                "meaning": "跟靶速度波动与微抖动比例高于同场景历史基线",
                "signal": "speed_cv / micro_jitter_ratio elevated",
                "refs": ["speed_cv", "micro_jitter_ratio"],
                "anchors_ms": anchors,
            })
        lr = metrics.get("lr_speed_ratio")
        if lr is not None and (lr < 0.88 or lr > 1.14):
            obs.append({
                "severity": "info",
                "meaning": f"左右横向跟靶速度不对称（左/右均速比 {lr:.2f}）",
                "signal": "lr_speed_ratio asymmetric",
                "refs": ["lr_speed_ratio"],
                "anchors_ms": [],
            })

    if spm_curve:
        drop_pct = spm_curve.get("spm_peak_drop_pct", 0.0)
        half_pct = spm_curve.get("spm_half_change_pct", 0.0)
        wb = spm_curve.get("worst_block")
        wb_ms = [wb["t_mid"] * 1000.0] if wb else []
        if drop_pct <= -12.0:
            obs.append({
                "severity": "info",
                "meaning": f"每分钟分数在 {spm_curve['spm_peak_s']}s 见顶（{spm_curve['spm_peak']:.0f}）后回撤 {abs(drop_pct):.1f}%",
                "signal": "spm_peak_drop high",
                "refs": ["spm_peak", "spm_peak_drop_pct"],
                "anchors_ms": [spm_curve["spm_peak_s"] * 1000.0] + wb_ms,
            })
        if half_pct <= -15.0:
            obs.append({
                "severity": "info",
                "meaning": f"后半程即时每分钟分数较前半程下滑 {abs(half_pct):.1f}%（节奏掉速）",
                "signal": "spm_second_half drop",
                "refs": ["spm_half_change_pct"],
                "anchors_ms": wb_ms,
            })

    return obs


def analyze_run(
    domain: str,
    records: List[Tuple[float, int, int, int]],
    stats: Optional[Dict[str, Any]],
    perf: Optional[Dict[str, Any]],
    perf_timeline_fn=None,
) -> Dict[str, Any]:
    """Unified kinematic analysis dispatch across all 4 aiming domains."""
    if domain == "flicking":
        res = analyze_flicking(records, stats, perf)
    elif domain == "dynamic_clicking":
        res = analyze_dynamic_clicking(records, stats, perf)
    elif domain == "target_switching":
        res = analyze_target_switching(records, stats, perf)
    else:
        res = analyze_continuous_tracking(records, stats, perf, perf_timeline_fn=perf_timeline_fn)

    duration_s = max(1, int(round(float((stats or {}).get("duration_ms") or 60000) / 1000.0)))
    perf_events = (perf or {}).get("events") or []
    spm = analyze_spm_curve(perf_events, perf_timeline_fn, duration_s=duration_s)
    res["spm_curve"] = spm
    if spm:
        res["metrics"]["spm_peak"] = spm["spm_peak"]
        res["metrics"]["spm_peak_drop_pct"] = spm["spm_peak_drop_pct"]
        res["metrics"]["spm_half_change_pct"] = spm["spm_half_change_pct"]
    return res
