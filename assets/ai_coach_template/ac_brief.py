#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""AI Coach — 本地 4 题型瞄准教练简报生成器（零视频、零付费 API）

支持数据源（自动去重融合）：
  1. native     : recorder.py 静默采集的极简对局存档 (*.krun.gz)
  2. ac_run     : Aiming Cookie 原始采集 (runs/*/trace-*.bin)
  3. refleks    : RefleK's 轨迹存档 (*.refleks)
  4. kovaak_csv : KovaaK's 战绩汇总 (*Stats.csv)

用法:
  py ac_brief.py --new                 # 仅分析未复盘过的新对局（防重复）
  py ac_brief.py --last 1              # 最新 1 局
  py ac_brief.py --scenario "Pasu"     # 按场景筛选最新局
  py ac_brief.py --list 15             # 列出最近 15 局跨源记录
  py ac_brief.py --status              # 查看录制器与未分析状态
  py ac_brief.py --calibrate           # 用 47 局 Aiming Cookie 校准本地公式
  py ac_brief.py --analysis 240        # 指定 Aiming Cookie 分析 ID
"""
from __future__ import annotations

import argparse
import json
import math
import os
import re
import shutil
import stat
import statistics
import subprocess
import sys
from bisect import bisect_left, bisect_right
from collections import Counter
from contextlib import ExitStack
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any, Dict, Iterator, List, Optional, Tuple

from coach_document_io import (
    load_json, safe_windows_filename, _strict_object, _sibling_tmp, _stage_json, _coach_state_write_lock,
)

import kinematics as km
import perf_parser as pp
import sce_parser
import sources
from route3_evidence import (
    ROUTE3_BACKFILL_COORD, ROUTE3_SYNTHETIC_HASHES, fmt_num, _fmt_streak_ms, _route3_results_header,
    _route3_integrity_conflict, _route3_unverified_window, _route3_is_valid_3d, _route3_is_continuous_tracking,
    _route3_is_beam_like, _reversal_latency, _tracking_gain, _route3_gain_quartiles,
    _route3_report_shape, _finite_number, _route3_spatial_obs as _classify_spatial_observations,
)
from route3_replay import _format_route3_replay_digest_lines
from route3_sensitivity import (
    _build_sensitivity_bucket_comparison_markdown, _landing_gain_medians,
)

ROOT = sources.AC_ROOT
BASE_DIR = sources.BASE_DIR
CST = timezone(timedelta(hours=8))
STATE_FILE = os.path.join(BASE_DIR, ".state.json")

DOMAIN_CN = {
    "flicking": "甩枪(flicking)",
    "dynamic_clicking": "动态点射(dynamic_clicking)",
    "target_switching": "转火(target_switching)",
    "continuous_tracking": "跟靶(continuous_tracking)",
}

METRIC_META_FLICK = [
    ("path_efficiency", "路径效率", "直线距离/实际路径，越高越省"),
    ("straightness", "直线度", "轨迹是否够直"),
    ("reverse_ratio", "反向修正占比", "收尾来回拉锯的程度"),
    ("direction_reverse_ratio", "方向反转占比", "同上，按方向符号统计"),
    ("corrective_count", "修正次数", "一次甩枪里补了几次"),
    ("submovement_count", "子动作数", "一次移动被拆成几段"),
    ("submovement_overlap", "子动作重叠度", "主移动与修正是否分离"),
    ("trough_depth_ratio", "回落深度比", "过冲后回拉的幅度"),
    ("decel_frac", "减速占比", "减速段占整个移动时间的比例"),
    ("peak_position_pct", "峰值位置", "速度峰值出现在行程的百分之几处"),
    ("time_to_peak_ms", "到峰时间(ms)", "起步到速度峰值"),
    ("movement_duration_ms", "移动时长(ms)", "单次甩枪总时长"),
    ("settle_duration_ms", "停稳时长(ms)", "到位后残余抖动"),
    ("peak_speed", "峰值速度", "raw counts/s"),
    ("mean_speed", "平均速度", "raw counts/s"),
    ("sparc", "SPARC 平滑度", "越接近 0 越平滑（跨设备不可直接比）"),
    ("flick_count", "甩枪次数", "本局计入的移动事件数"),
    ("displacement", "位移量", "raw counts"),
    ("flick_path_length", "甩枪路径长", "raw counts"),
]

METRIC_META_DYNAMIC = [
    ("path_efficiency", "路径效率", "直线距离/实际路径，越高越省"),
    ("reverse_ratio", "反向修正占比", "收尾阶段速度再加速比例"),
    ("corrective_count", "修正次数", "一次移动中逆向调整段数"),
    ("decel_frac", "减速占比", "减速段占整个移动时间的比例"),
    ("time_to_peak_ms", "到峰时间(ms)", "起步到速度峰值"),
    ("movement_duration_ms", "移动时长(ms)", "单次移动总时长"),
    ("settle_duration_ms", "停稳时长(ms)", "末端停稳时间"),
    ("pre_click_speed_80ms", "点击前80ms均速", "开火瞬间是否保持跟靶速度 (counts/s)"),
    ("click_on_move_ratio", "行进中开火占比", "点击前速度 >300 counts/s 的比例"),
    ("inter_click_cv", "开火节奏波动(CV)", "点击间隔变异系数，越低越稳"),
    ("peak_speed", "峰值速度", "raw counts/s"),
    ("mean_speed", "平均速度", "raw counts/s"),
    ("sparc", "SPARC 平滑度", "越接近 0 越平滑"),
    ("flick_count", "开火次数", "计入的点击片段数"),
]

METRIC_META_SWITCHING = [
    ("switch_duration_ms", "转火耗时(ms)", "上个击杀结束到切入新目标的纯转火时间"),
    ("switch_peak_speed", "转火峰值速度", "转火阶段最大角速度 (counts/s)"),
    ("switch_path_efficiency", "转火路径效率", "转火段直线位移/实际路径"),
    ("switch_decel_frac", "转火减速占比", "转火减速段比例"),
    ("switch_reverse_ratio", "转火反向修正", "转火收尾再加速比例"),
    ("switch_corrective_count", "转火修正次数", "转火末端回拉次数"),
    ("switch_displacement", "转火位移量", "raw counts"),
    ("hold_ttk_ms", "单杀耗时 TTK(ms)", "粘住目标到完成击杀的中位时间"),
    ("hold_accuracy", "单杀命中率(%)", "击杀阶段逐次命中率中位数"),
    ("hold_mean_speed", "控枪跟靶速度", "击杀阶段均速 (counts/s)"),
    ("hold_reversals_per_kill", "单杀内折返次数", "击杀阶段水平方向往复调整次数"),
    ("overshot_ratio", "过射子弹占比", "OverShots / 总开火数（越低越好）"),
    ("overshots_per_kill", "单杀多余开火", "每次击杀额外空射的子弹数"),
    ("fight_time_ratio", "交战时间占比", "Fight Time / 总局时"),
    ("switch_count", "转火片段数", "有效切目标统计数"),
]

METRIC_META_TRACKING = [
    ("mean_speed", "跟靶均速", "raw counts/s"),
    ("p90_speed", "90分位速度", "高频突发拉枪参考 (counts/s)"),
    ("speed_cv", "速度波动系数(CV)", "16ms 平滑速度变异系数，越低越稳"),
    ("sparc", "SPARC 平滑度", "2s 窗口中位平滑度，越接近 0 越顺滑"),
    ("micro_jitter_ratio", "高频微抖动比", "加速度符号高频反转占比，越低手越稳"),
    ("x_reversals_per_min", "每分钟横向折返", "确认换向次数/分钟"),
    ("turnaround_dwell_ms", "折返停滞耗时(ms)", "变向前后低速停顿时间"),
    ("post_reversal_speed_ratio", "折返后150ms拉速比", "鼠标横向换向后峰值速度 / 活跃速度中位数"),
    ("lr_speed_ratio", "左右跟靶对称比", "左向均速/右向均速，越接近 1.00 越对称"),
    ("overshot_ratio", "过射占比", "OverShots / 总射击（如有击杀）"),
]

DOMAIN_METRICS = {
    "flicking": METRIC_META_FLICK,
    "dynamic_clicking": METRIC_META_DYNAMIC,
    "target_switching": METRIC_META_SWITCHING,
    "continuous_tracking": METRIC_META_TRACKING,
}


def read_state() -> Dict[str, Any]:
    state = _strict_object(Path(STATE_FILE))
    for key in ("history", "history_keys"):
        if key in state and not isinstance(state[key], list):
            raise ValueError(f".state.json 的 {key} 格式异常")
    if any(type(x) is not int for x in state.get("history", [])) or any(not isinstance(x,str) for x in state.get("history_keys", [])):
        raise ValueError(".state.json 的复盘历史内容异常")
    starts = state.get("route3_reviewed_starts", {})
    if not isinstance(starts, dict) or any(not isinstance(v, list) or any(type(t) is not int for t in v) for v in starts.values()):
        raise ValueError(".state.json 的跨源复盘记录格式异常")
    return state


def save_state(state: Dict[str, Any]) -> None:
    with ExitStack() as cleanup:
        path = Path(STATE_FILE)
        os.replace(_stage_json(path, state, cleanup), path)


# 与 sources.discover_unified_runs 的起始时间容差一致。
RUN_MATCH_MS = 4000


def _run_time_index(runs, scenarios):
    """只为待核对的场景排序。保留重复时间戳，不能让歧义局变成唯一匹配。"""
    groups = {}
    for run in runs:
        scenario = (run.get("scenario") or "").strip().lower()
        if scenario in scenarios and run.get("window_start_epoch_ms") is not None:
            groups.setdefault(scenario, []).append(run)
    index = {}
    for scenario, group in groups.items():
        group.sort(key=lambda r: r["window_start_epoch_ms"])
        index[scenario] = ([r["window_start_epoch_ms"] for r in group], group)
    return index


def _unique_run_in_window(index, scenario, start):
    times, group = index.get(scenario, ((), ()))
    lo = bisect_left(times, start - RUN_MATCH_MS)
    hi = bisect_right(times, start + RUN_MATCH_MS)
    return group[lo] if hi == lo + 1 else None


def pending_runs(runs, st, last_ts):
    """迁移时保留旧版截止点，此后按逐局记录筛选，允许倒序或跨场景复盘。"""
    floor = st.get("legacy_analyzed_through_ms", last_ts) or 0
    done = set(st.get("history_keys", []))
    # Route 3 与全源列表的起始时间可能有秒级差异，沿用 sources 的同场景合并容差。
    reviewed = st.get("route3_reviewed_starts", {})
    index = _run_time_index(runs, reviewed) if reviewed else {}
    for scenario, starts in reviewed.items():
        for start in starts:
            match = _unique_run_in_window(index, scenario, start)
            if match is not None:
                done.add(match["run_key"])
    return [r for r in runs if r["window_start_epoch_ms"] > floor and r["run_key"] not in done]


def mark_analyzed_state(
    run_keys: Optional[List[str]] = None,
    run_ts: Optional[int] = None,
    ac_ids: Optional[List[int]] = None,
    route3_starts: Optional[List[Tuple[str, int]]] = None,
) -> None:
    with _coach_state_write_lock(Path(STATE_FILE)):
        st = read_state()
        # 保留向后兼容的最大时间戳，但只在首次升级时冻结旧版覆盖范围。
        st.setdefault("legacy_analyzed_through_ms", st.get("last_analyzed_ts") or 0)
        if route3_starts:
            reviewed = st.setdefault("route3_reviewed_starts", {})
            for scenario, start in route3_starts:
                starts = reviewed.setdefault(scenario.strip().lower(), [])
                if start not in starts:
                    starts.append(start)
        if ac_ids:
            st["last_analyzed_id"] = max(ac_ids)
            hist = set(st.get("history", []))
            hist.update(ac_ids)
            st["history"] = sorted(hist)
        if run_keys:
            st["last_analyzed_key"] = run_keys[-1]
            hkeys = list(st.get("history_keys", []))
            for k in run_keys:
                if k not in hkeys:
                    hkeys.append(k)
            st["history_keys"] = hkeys
        if run_ts is not None:
            st["last_analyzed_ts"] = max(int(st.get("last_analyzed_ts") or 0), int(run_ts))
        st["last_analyzed_at"] = datetime.now(CST).isoformat()
        save_state(st)


_ISO_TS_RE = re.compile(
    r"^(\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2})(?::(\d{2})(?:\.(\d+))?)?([Zz]|[+-]\d{2}:\d{2})?$",
    re.ASCII,
)


def _parse_iso_datetime(s: str) -> Optional[datetime]:
    match = _ISO_TS_RE.fullmatch(s)
    if not match:
        return None
    base, seconds, frac, offset = match.groups(default="")
    # Python 3.8–3.10 仅接受 3 位或 6 位小数秒，统一截断到毫秒。
    millis = (frac + "000")[:3]
    if offset in ("Z", "z"):
        offset = "+00:00"
    elif offset:
        if int(offset[1:3]) > 23 or int(offset[-2:]) > 59:
            return None
        offset = f"{offset[:3]}:{offset[-2:]}"
    try:
        dt = datetime.fromisoformat(f"{base}:{seconds or '00'}.{millis}{offset}")
        if dt.tzinfo is None:
            dt = dt.replace(tzinfo=timezone.utc)
        # 保留偏移，用带时区的时间差计算毫秒，避免跨入 UTC 10000 年时溢出。
        return dt if dt >= datetime(1970, 1, 1, tzinfo=timezone.utc) else None
    except (ValueError, OverflowError):
        return None


def local_time_iso(iso: Optional[str]) -> str:
    if not iso:
        return "—"
    if not isinstance(iso, str):
        return iso
    dt = _parse_iso_datetime(iso.strip())
    if dt is None:
        return iso
    try:
        return dt.astimezone(CST).strftime("%Y-%m-%d %H:%M")
    except (ValueError, OverflowError):
        return iso


def delta_label(v: Optional[float], b: Optional[float]) -> str:
    """小基数指标用绝对差，避免 0.004 -> 0.006 显示 +50% 误导。"""
    if b is None or v is None:
        return "—"
    if abs(b) < 0.1 or abs(v) < 0.1:
        return f"{v - b:+.3f}"
    d = (v - b) / abs(b) * 100.0
    return f"{d:+.0f}%"


def find_ffmpeg(explicit: Optional[str] = None) -> Optional[str]:
    if explicit and os.path.exists(explicit):
        return explicit
    exe = shutil.which("ffmpeg")
    if exe:
        return exe
    cand = os.path.join(
        os.environ.get("LOCALAPPDATA", ""),
        "Microsoft",
        "WinGet",
        "Links",
        "ffmpeg.exe",
    )
    if cand and os.path.exists(cand):
        return cand
    return None


def _coach_prompt_header(domain: str) -> List[str]:
    return ["## 0. 复盘说明", "",
            "优先简洁说明表现、主要问题、下一局练法。只引用实测数字；"
            "观察、关联、假设与因果分开；缺证直说，长期判断需可比历史。"
            "没有充分证据不要强行找问题或制造进步。未明确要求不执行深度研究。", ""]


# ---------------------------------------------------------------------------
# Aiming Cookie legacy compatibility (preserves exact #240 §7 numbers)
# ---------------------------------------------------------------------------

def _ac_analysis_dir(aid: int) -> str:
    return os.path.join(ROOT, "analyses", str(aid))


def _ac_read_facts(aid: int) -> Tuple[Dict[str, Any], List[str]]:
    ev = load_json(os.path.join(_ac_analysis_dir(aid), "evidence.json"), {}) or {}
    facts: Dict[str, Any] = {}
    canonical = ev.get("canonical_run_facts") if isinstance(ev, dict) else None
    if not isinstance(canonical, dict):
        return facts, []
    sections = canonical.get("sections")
    if isinstance(sections, list):
        for sec in sections:
            if isinstance(sec, dict) and isinstance(sec.get("facts"), dict):
                facts.update(sec["facts"])
    lims = canonical.get("limitations")
    return facts, [s for s in lims if isinstance(s, str)] if isinstance(lims, list) else []


def _ac_read_stats_txt(aid: int) -> Optional[Dict[str, int]]:
    path = os.path.join(_ac_analysis_dir(aid), "stats.txt")
    if not os.path.exists(path):
        return None
    shots = hits = kills = 0
    try:
        with open(path, encoding="utf-8-sig") as f:
            hdr = f.readline()
            if "Kill #" not in hdr:
                return None
            for line in f:
                parts = line.strip().split(",")
                if len(parts) < 9:
                    continue
                fired, hit = pp._safe_int(parts[5]), pp._safe_int(parts[6])
                if fired is None or hit is None:
                    return None
                kills += 1
                shots += fired
                hits += hit
    except (OSError, ValueError, OverflowError):
        return None
    return {"kills": kills, "shots": shots, "hits": hits}


def _ac_scenario_facts(aid: int) -> str:
    sr = load_json(os.path.join(_ac_analysis_dir(aid), "scenario_reading.json"), {}) or {}
    pf = sr.get("parameter_facts") or {}
    lines = []
    for t in pf.get("targets") or []:
        ch = t.get("character") or {}
        lines.append(
            f"- 靶子：{ch.get('name', '?')} ×{t.get('instances', '?')}，"
            f"碰撞半径 {ch.get('main_bb_radius', '?')}，移动类型 {ch.get('movement_type', '?')}，"
            f"移动速度 {ch.get('max_speed', '?')}，重生延迟 {ch.get('respawn_delay_s', '?')}"
        )
    for key in ("activation_basis", "time_limit_s", "spawn_mode"):
        if pf.get(key) not in (None, ""):
            lines.append(f"- {key}: {pf[key]}")
    eco = sr.get("economy") or {}
    if eco:
        lines.append("- 计分/节奏：" + json.dumps(eco, ensure_ascii=False)[:220])
    return "\n".join(lines) if lines else "- （本局没有场景参数快照）"


def build_ac_legacy_brief(aid: int, analyses: Dict[int, Dict[str, Any]], trend_n: int = 6) -> str:
    """Exact Aiming Cookie analyses/<id> brief when official metrics.json is present."""
    adir = _ac_analysis_dir(aid)
    ov = load_json(os.path.join(adir, "overview.json"), {}) or {}
    raw_m = load_json(os.path.join(adir, "metrics.json"), {}) or {}
    metrics = {k: (v.get("value"), v.get("distribution"), v.get("availability")) for k, v in raw_m.items()}
    scenario = ov.get("scenario", "?")
    facts, fact_limits = _ac_read_facts(aid)
    st = _ac_read_stats_txt(aid)

    # Same-scenario prior 20 analyses baseline
    prior_ids = [i for i in reversed(sorted(analyses.keys())) if i < aid and analyses[i].get("scenario") == scenario][:20]
    rows: Dict[str, List[float]] = {}
    for pid in prior_ids:
        pm = load_json(os.path.join(_ac_analysis_dir(pid), "metrics.json"), {}) or {}
        for k, v in pm.items():
            if v.get("availability") == "available" and isinstance(v.get("value"), (int, float)):
                rows.setdefault(k, []).append(float(v["value"]))
    base = {k: statistics.median(v) for k, v in rows.items() if v}

    kills = facts.get("kills")
    misses = facts.get("misses")
    hits = facts.get("hits")
    if st and (kills is None or hits is None):
        kills, hits = st["kills"], st["hits"]
        misses = st["shots"] - st["hits"] if misses is None else misses
    acc = (hits / (hits + misses) * 100.0) if (hits and misses is not None and (hits + misses)) else None

    out = ["# Aiming Cookie 教练简报（本机生成，无需联网）", ""]
    out.extend(_coach_prompt_header(ov.get("analysis_type", "flicking")))
    out.extend(["## 1. 本局", ""])
    out.append(f"- 分析编号：analysis:{aid}")
    out.append(f"- 场景：{scenario}（{ov.get('analysis_type', '?')}，证据模式 {ov.get('input_mode', '?')}）")
    out.append(f"- 完成时间：{local_time_iso(ov.get('completed_at'))}")
    avail = ov.get("evidence_availability") or {}
    if avail:
        srcs = avail.get("sources") or {}
        cov = avail.get("coverage")
        out.append(
            "- 证据源：" + "、".join(f"{k}={v}" for k, v in srcs.items())
            + (f"，时间轴覆盖率 {cov:.1%}" if isinstance(cov, (int, float)) else "")
        )
    out.extend(["", "## 2. 成绩", ""])
    if kills is not None:
        out.append(f"- 击杀 {fmt_num(kills)}，空枪 {fmt_num(misses) if misses is not None else '—'}" + (f"，命中率 {acc:.1f}%" if acc else ""))
    if facts.get("score") is not None:
        out.append(f"- 分数 {fmt_num(facts.get('score'))}，平均 TTK {fmt_num(facts.get('avg_ttk_s'))}s，死亡 {fmt_num(facts.get('deaths'))}")

    out.extend(["", "## 3. 运动学指标（本局 vs 同场景历史中位数）", "", f"历史基线：同场景前 {len(prior_ids)} 局中位数", ""])
    out.extend(["| 指标 | 本局 | 历史中位 | 偏离 | 说明 |", "|---|---|---|---|---|"])
    for key, name, desc in METRIC_META_FLICK:
        if key not in metrics:
            continue
        v, _d, availability = metrics[key]
        if availability != "available" or not isinstance(v, (int, float)):
            continue
        out.append(f"| {name} | {fmt_num(v)} | {fmt_num(base.get(key))} | {delta_label(v, base.get(key))} | {desc} |")

    dist_lines = []
    for k in ("movement_duration_ms", "settle_duration_ms", "time_to_peak_ms", "decel_frac", "reverse_ratio"):
        if k in metrics and metrics[k][1]:
            d = metrics[k][1]
            dist_lines.append(
                f"- {k}: p25 {fmt_num(d.get('p25'))} / 中位 {fmt_num(d.get('median'))} / "
                f"p75 {fmt_num(d.get('p75'))} / p90 {fmt_num(d.get('p90'))} / 极值 {fmt_num(d.get('min'))}~{fmt_num(d.get('max'))}"
            )
    if dist_lines:
        out.extend(["", "分布（同一局内逐次甩枪）："] + dist_lines)

    out.extend(["", "## 4. 官方诊断规则给出的结论", ""])
    issues = (ov.get("diagnosis") or {}).get("issues") or []
    if issues:
        for i in issues:
            out.append(f"- [{i.get('severity', '?')}] {i.get('plain_language_meaning', '')}（信号 {i.get('signal')}；指标 {', '.join(i.get('metric_refs') or [])}）")
            anchors = i.get("time_anchors") or []
            if anchors:
                out.append("  - 可回看的时刻：" + "，".join(f"{a.get('ms', 0)/1000:.1f}s" for a in anchors[:3]))
            lim = i.get("limitations") or []
            if lim:
                out.append(f"  - 规则自身的不确定性：{', '.join(lim)}")
    else:
        out.append("- 本局没有触发任何诊断规则（不代表没问题，只代表规则没命中）")

    events = load_json(os.path.join(adir, "events.json"), [])
    flicks = [e for e in events if isinstance(e, dict) and e.get("event_type") == "flick" and e.get("metrics")]
    if flicks:
        durs = [f["metrics"].get("movement_duration_ms", 0) for f in flicks]
        med = statistics.median(durs)
        slow = sorted(flicks, key=lambda f: -f["metrics"].get("movement_duration_ms", 0))[:3]
        corr = sorted(flicks, key=lambda f: (-f["metrics"].get("corrective_count", 0), -f["metrics"].get("movement_duration_ms", 0)))[:3]
        eff = sorted(flicks, key=lambda f: f["metrics"].get("path_efficiency", 9))[:3]
        out.extend(["", "## 4b. 事件级线索（可在 History 里按秒回看）", ""])
        out.append(f"- 逐次甩枪 {len(flicks)} 次，中位 {med:.0f}ms，超过 700ms 的 {sum(1 for d in durs if d > 700)} 次")
        out.append("- 最慢：" + "；".join(f"{f['id']} {f['metrics']['movement_duration_ms']:.0f}ms（修正 {f['metrics'].get('corrective_count', 0)} 次）" for f in slow))
        out.append("- 修正最多：" + "；".join(f"{f['id']} {f['metrics'].get('corrective_count', 0)} 次修正 / {f['metrics']['movement_duration_ms']:.0f}ms" for f in corr))
        out.append("- 路径效率最低：" + "；".join(f"{f['id']} {f['metrics'].get('path_efficiency', 0):.2f}（{f['metrics']['movement_duration_ms']:.0f}ms）" for f in eff))
        miss_times = [e.get("relative_ms") for e in events if isinstance(e, dict) and e.get("payload_type") == "shotsMissed"]
        if miss_times:
            out.append("- 空枪时刻：" + " / ".join(f"{t/1000:.0f}s" for t in miss_times if t is not None))
            hit = 0
            for t in miss_times:
                for f in flicks:
                    if f["start_ms"] <= t <= f.get("settle_end_ms", f["end_ms"]):
                        if f["metrics"].get("movement_duration_ms", 0) > med and f["metrics"].get("corrective_count", 0) >= 2:
                            hit += 1
                        break
            out.append(f"- 其中 {hit}/{len(miss_times)} 发落在“时长高于中位且修正 ≥2 次”的甩枪里（performance 计数为秒级对齐，只作线索不作定论）")

    out.extend(["", "## 5. 证据边界", ""])
    lims = list((ov.get("data_quality") or {}).get("limitations") or []) + fact_limits
    out.append("- " + ("；".join(dict.fromkeys(lims)) if lims else "无"))

    out.extend(["", "## 6. 跨局走势（同场景最近几局）", ""])
    trend_ids = [i for i in sorted(analyses.keys()) if i <= aid and analyses[i].get("scenario") == scenario][-trend_n:]
    out.extend(["| 分析 | 时间 | 击杀 | 空枪 | 命中率 | 分数 | 减速占比 | 反向修正 | 路径效率 |", "|---|---|---|---|---|---|---|---|---|"])
    for i in trend_ids:
        o = analyses[i]["overview"]
        f, _ = _ac_read_facts(i)
        s = _ac_read_stats_txt(i)
        h = f.get("hits") if f.get("hits") is not None else (s or {}).get("hits")
        mi = f.get("misses") if f.get("misses") is not None else (((s or {}).get("shots", 0) - (s or {}).get("hits", 0)) if s else None)
        a = (h / (h + mi) * 100.0) if (h and mi is not None and (h + mi)) else None
        mm = load_json(os.path.join(_ac_analysis_dir(i), "metrics.json"), {}) or {}
        g = lambda k: fmt_num(mm.get(k, {}).get("value")) if isinstance(mm.get(k, {}).get("value"), (int, float)) else "—"
        out.append(
            f"| {i} | {local_time_iso(o.get('completed_at'))[:10]} | {fmt_num(f.get('kills'))} | {fmt_num(mi)} | "
            + (f"{a:.1f}%" if a else "—")
            + f" | {fmt_num(f.get('score'))} | {g('decel_frac')} | {g('reverse_ratio')} | {g('path_efficiency')} |"
        )
    out.extend(["", "## 7. 场景事实（靶子参数）", "", _ac_scenario_facts(aid), "", "---"])
    out.append("（以上全部来自本机 Aiming Cookie 的确定性分析；本文件不含录像，时间戳可直接在 History 里拖动回看。）")
    return "\n".join(out)


# ---------------------------------------------------------------------------
# Unified 4-domain brief builder
# ---------------------------------------------------------------------------

def _scenario_reading_snippet(scenario: str, analyses: Dict[int, Dict[str, Any]]) -> Optional[str]:
    """Find scenario_reading.json from any matching Aiming Cookie analysis if present."""
    sc_low = (scenario or "").strip().lower()
    for aid in reversed(sorted(analyses.keys())):
        if (analyses[aid].get("scenario") or "").strip().lower() == sc_low:
            sr_p = os.path.join(_ac_analysis_dir(aid), "scenario_reading.json")
            if os.path.exists(sr_p):
                return _ac_scenario_facts(aid)
    return None


def _build_domain_clues(
    domain: str,
    ev: Dict[str, Any],
    obs: List[Dict[str, Any]],
    r3_data: Optional[Dict[str, Any]] = None,
) -> List[str]:
    """第 4 节：RawInput 运动学观察项 + Route 3 3D 空间证据观察项。

    `r3_data` 为本局配对的 Route 3 会话（可为空）；只在确实配对到会话时才追加
    3D 证据条目，避免无遥测时凭空生成空间结论。
    """
    out = ["## 4. 观察项与事件级线索", ""]
    if obs:
        for o in obs:
            line = f"- [{o['severity']}] {o['meaning']}（信号 {o['signal']}；指标 {', '.join(o['refs'])}）"
            out.append(line)
            if o.get("anchors_ms"):
                out.append("  - 关注时刻：" + "，".join(f"{t/1000:.1f}s" for t in o["anchors_ms"][:3]) + "（阈值未校准，作受控实验假设）")
    elif ev:
        out.append("- 本局未触发显著异常规则")
    else:
        out.append("- 没有可用的鼠标轨迹事件，不评价动作")

    if r3_data:
        spatial = _route3_spatial_obs(r3_data)
        if spatial:
            out.append("")
            out.append("3D 空间证据（Route 3 · 阈值未校准，仅作受控实验假设）：")
            for o in spatial:
                out.append(f"- [{o['severity']}] {o['meaning']}（信号 {o['signal']}；指标 {', '.join(o['refs'])}）")

    if not ev:
        return out
    out.extend(["", "### 事件级线索", ""])
    if domain in ("flicking", "dynamic_clicking"):
        fc = ev.get("flick_count", 0)
        med = ev.get("median_duration_ms", 0.0)
        out.append(f"- 逐次移动 {fc} 次，中位 {med:.0f}ms，超过 700ms 的 {ev.get('over_700ms_count', 0)} 次")
        if ev.get("slowest"):
            out.append("- 最慢：" + "；".join(
                f"{f['id']}@{f['end_ms']/1000:.1f}s {f['metrics']['movement_duration_ms']:.0f}ms（修正 {int(f['metrics'].get('corrective_count', 0))} 次）"
                for f in ev["slowest"]
            ))
        if ev.get("most_corrective"):
            out.append("- 修正最多：" + "；".join(
                f"{f['id']}@{f['end_ms']/1000:.1f}s {int(f['metrics'].get('corrective_count', 0))} 次修正/{f['metrics']['movement_duration_ms']:.0f}ms"
                for f in ev["most_corrective"]
            ))
        if ev.get("lowest_efficiency"):
            out.append("- 路径效率最低：" + "；".join(
                f"{f['id']}@{f['end_ms']/1000:.1f}s {f['metrics'].get('path_efficiency', 0):.2f}（{f['metrics']['movement_duration_ms']:.0f}ms）"
                for f in ev["lowest_efficiency"]
            ))
        if ev.get("hit_median_dur_ms") is not None and ev.get("miss_median_dur_ms") is not None:
            line = (
                f"- 命中 vs 空枪对比：命中中位 {ev['hit_median_dur_ms']:.0f}ms / 修正 {ev['hit_median_corr']:.1f} 次"
                f" vs 空枪中位 {ev['miss_median_dur_ms']:.0f}ms / 修正 {ev['miss_median_corr']:.1f} 次"
            )
            if domain == "dynamic_clicking" and ev.get("hit_pre_click_speed") is not None:
                line += f"；点击前80ms均速 {ev['hit_pre_click_speed']:.0f} vs {ev['miss_pre_click_speed']:.0f} counts/s"
            out.append(line)
        mt = ev.get("miss_times_ms") or []
        if mt:
            tag = "精确点击对齐" if ev.get("miss_times_exact") else "秒级对齐线索"
            mt_str = " / ".join(f"{t/1000:.1f}s" for t in mt[:12]) + (f" ...共{len(mt)}发" if len(mt) > 12 else "")
            out.append(f"- 空枪时刻({tag})：{mt_str}")
            out.append(f"- 其中 {ev.get('miss_in_slow_corr', 0)}/{len(mt)} 发落在“时长>中位 且 修正≥2次”的窗口内")
        if domain == "dynamic_clicking" and ev.get("miss_streak_max", 0) >= 2:
            out.append(f"- 最长连续空枪：{ev['miss_streak_max']} 连空")

    elif domain == "target_switching":
        out.append(f"- 有效转火 {ev.get('switch_count', 0)} 次，完整击杀控枪 {ev.get('hold_count', 0)} 次")
        if ev.get("slowest_switches"):
            out.append("- 最慢转火：" + "；".join(
                f"@{s['end_ms']/1000:.1f}s {s['metrics']['movement_duration_ms']:.0f}ms（效率 {s['metrics']['path_efficiency']:.2f}）"
                for s in ev["slowest_switches"]
            ))
        if ev.get("longest_holds"):
            out.append("- 耗时最长击杀：" + "；".join(
                f"#{h['kill_num']}@{h['end_ms']/1000:.1f}s TTK {h['ttk_ms']:.0f}ms（命中 {h['accuracy']:.0f}%，过射 {h['overshots']}）"
                for h in ev["longest_holds"]
            ))
        if ev.get("worst_overshots"):
            out.append("- 过射最多击杀：" + "；".join(
                f"#{h['kill_num']}@{h['end_ms']/1000:.1f}s 过射 {h['overshots']} 发（总射击 {h['shots']}）"
                for h in ev["worst_overshots"]
            ))

    elif domain == "continuous_tracking":
        blks = ev.get("blocks_10s") or []
        if any(b["acc"] is not None for b in blks):
            out.append("- 每 10 秒命中率走势：" + " → ".join(
                f"{b['label']} {b['acc']:.1f}%" if b["acc"] is not None else f"{b['label']} —"
                for b in blks
            ))
        hl = ev.get("hi_vs_lo")
        if hl:
            out.append(
                f"- 高/低准度秒对比：最佳25%秒均准度 {hl['hi_acc']:.1f}%（均速 {hl['hi_speed']:.0f}，折返 {hl['hi_revs']:.1f}/s）"
                f" vs 最差25%秒 {hl['lo_acc']:.1f}%（均速 {hl['lo_speed']:.0f}，折返 {hl['lo_revs']:.1f}/s）"
            )
        if ev.get("worst_seconds"):
            out.append("- 最差 3 个掉准度秒：" + "；".join(
                f"{w['sec']}~{w['sec']+1}s 准度 {w['acc']:.1f}%（{w['hits']}/{w['shots']}，折返 {w['reversals']} 次，均速 {w['mean_speed']:.0f}）"
                for w in ev["worst_seconds"]
            ))
    return out


def _trend_table(domain: str, trend_runs: List[Dict[str, Any]]) -> List[str]:
    if domain == "continuous_tracking":
        lines = ["| 序号 | 时间 | 命中率 | 分数 | 跟靶均速 | 速度波动CV | 微抖动 | 折返/分 | 拉速比 |", "|---|---|---|---|---|---|---|---|---|"]
        for r in trend_runs:
            f = r.get("facts") or {}
            h, mi = f.get("hits"), f.get("misses")
            a = (h / (h + mi) * 100.0) if (h is not None and mi is not None and (h + mi)) else None
            mm = r.get("metrics") or {}
            g = lambda k: fmt_num(mm.get(k)) if isinstance(mm.get(k), (int, float)) else "—"
            lines.append(
                f"| #{r['seq_id']} | {r['date_str']} | " + (f"{a:.1f}%" if a is not None else "—")
                + f" | {fmt_num(f.get('score'))} | {g('mean_speed')} | {g('speed_cv')} | {g('micro_jitter_ratio')} | {g('x_reversals_per_min')} | {g('post_reversal_speed_ratio')} |"
            )
        return lines

    if domain == "target_switching":
        lines = ["| 序号 | 时间 | 击杀 | 命中率 | 分数 | 转火ms | 单杀TTKms | 过射占比 | 转火效率 |", "|---|---|---|---|---|---|---|---|---|"]
        for r in trend_runs:
            f = r.get("facts") or {}
            h, mi = f.get("hits"), f.get("misses")
            a = (h / (h + mi) * 100.0) if (h is not None and mi is not None and (h + mi)) else None
            mm = r.get("metrics") or {}
            g = lambda k: fmt_num(mm.get(k)) if isinstance(mm.get(k), (int, float)) else "—"
            lines.append(
                f"| #{r['seq_id']} | {r['date_str']} | {fmt_num(f.get('kills'))} | "
                + (f"{a:.1f}%" if a is not None else "—")
                + f" | {fmt_num(f.get('score'))} | {g('switch_duration_ms')} | {g('hold_ttk_ms')} | {g('overshot_ratio')} | {g('switch_path_efficiency')} |"
            )
        return lines

    # flicking / dynamic_clicking
    lines = ["| 序号 | 时间 | 击杀 | 空枪 | 命中率 | 分数 | 减速占比 | 反向修正 | 路径效率 |", "|---|---|---|---|---|---|---|---|---|"]
    for r in trend_runs:
        f = r.get("facts") or {}
        h, mi = f.get("hits"), f.get("misses")
        a = (h / (h + mi) * 100.0) if (h is not None and mi is not None and (h + mi)) else None
        mm = r.get("metrics") or {}
        g = lambda k: fmt_num(mm.get(k)) if isinstance(mm.get(k), (int, float)) else "—"
        lines.append(
            f"| #{r['seq_id']} | {r['date_str']} | {fmt_num(f.get('kills'))} | {fmt_num(mi)} | "
            + (f"{a:.1f}%" if a is not None else "—")
            + f" | {fmt_num(f.get('score'))} | {g('decel_frac')} | {g('reverse_ratio')} | {g('path_efficiency')} |"
        )
    return lines


def _build_spm_section(spm: Optional[Dict[str, Any]], baseline: Dict[str, float]) -> List[str]:
    if not spm:
        return []
    out = ["", "## 3b. 每分钟分数曲线（SPM / 局内节奏）", ""]
    b_drop = baseline.get("spm_peak_drop_pct")
    b_drop_str = f"，历史中位回撤 {b_drop:+.1f}%" if isinstance(b_drop, (int, float)) else ""
    out.append(
        f"- 峰值 SPM **{spm['spm_peak']:.0f}**（@{spm['spm_peak_s']}s）→ 终局 **{spm['spm_final']:.0f}**"
        f"（峰值回撤 {spm['spm_peak_drop_pct']:+.1f}%{b_drop_str}）；"
        f"前半程即时 {spm['spm_first_half']:.0f} → 后半程 {spm['spm_second_half']:.0f}（{spm['spm_half_change_pct']:+.1f}%）"
    )
    samples = spm.get("curve_samples") or []
    if samples:
        s_txt = " → ".join(
            f"{t}s:{sp:.0f}" + (f"/{ac:.0f}%" if ac is not None else "")
            for t, sp, ac in samples
        )
        out.append(f"- 曲线采样(黄线SPM/蓝线准度)：{s_txt}")

    blks = spm.get("blocks_10s") or []
    if blks:
        out.extend(["", "| 区间 | 累计SPM(黄线) | 区间即时SPM | 累计准度(蓝线) | 区间准度 |", "|---|---|---|---|---|"])
        for b in blks:
            ca = f"{b['cum_acc']:.1f}%" if b["cum_acc"] is not None else "—"
            ba = f"{b['block_acc']:.1f}%" if b["block_acc"] is not None else "—"
            out.append(f"| {b['label']} | {b['cum_spm']:.0f} | {b['block_spm']:.0f} | {ca} | {ba} |")

    wb = spm.get("worst_block")
    if wb:
        ba = f"，准度 {wb['block_acc']:.1f}%" if wb["block_acc"] is not None else ""
        out.append(f"- 最弱 10 秒区间：{wb['label']}（即时 SPM {wb['block_spm']:.0f}{ba}）")
    neg = spm.get("neg_score_secs") or []
    if neg:
        n_txt = " / ".join(f"{t}s({ds:+.1f})" for t, ds in neg[:8]) + (f" ...共{len(neg)}秒" if len(neg) > 8 else "")
        out.append(f"- 负分秒（命中率乘数稀释拉低累计分）：{n_txt}")
    return out


def _build_sce_lines(sce: Optional[Dict[str, Any]], domain: str, metrics: Dict[str, Any]) -> List[str]:
    if not sce:
        return []
    lines: List[str] = []
    pt = sce.get("primary_target")
    if pt:
        shape_key = str(pt.get("collider_shape") or "sphere").strip().lower()
        shape_label = {
            "box": "盒体 (Box)",
            "capsule": "胶囊柱体 (Capsule)",
            "sphere": "球体 (Sphere)",
        }.get(shape_key, shape_key)
        tgt_s = (
            f"- 靶子物理(.sce)：{pt['character_name']} ×{pt['instances']}，"
            f"碰撞体 {shape_label}，"
            f"半径 {pt['radius']:.1f}（高 {pt['height']:.1f}），"
            f"移动速度 {pt['max_speed']:.0f}，血量 {pt['max_health']:g}，"
            f"重生延迟 [{pt['min_respawn_s']:g}, {pt['max_respawn_s']:g}]s"
        )
        lines.append(tgt_s)
        if pt["max_speed"] > 0:
            dodge_parts = []
            if pt.get("lr_change_s"):
                dodge_parts.append(f"左右变向间隔 [{pt['lr_change_s'][0]:g}, {pt['lr_change_s'][1]:g}]s")
            if pt.get("dist_range") and pt["dist_range"][1] < 50000:
                dodge_parts.append(f"交战距离 [{pt['dist_range'][0]:.0f}, {pt['dist_range'][1]:.0f}]")
            if pt.get("jump_freq", 0) > 0:
                dodge_parts.append(f"跳跃频率 {pt['jump_freq']:g}")
            if dodge_parts:
                lines.append("- AI 走位(.sce)：" + "，".join(dodge_parts))
    w = sce.get("weapon")
    if w:
        htk = sce.get("hits_to_kill")
        min_ttk = sce.get("min_theoretical_ttk_ms")
        w_line = (
            f"- 武器与理论下限(.sce)：{w['name']}（单发 {w['damage_per_shot']:g} 伤 / 间隔 {w['time_between_shots_s']:g}s）"
        )
        if htk is not None:
            w_line += f"，需命中 {htk} 发击杀"
        if min_ttk is not None and min_ttk > 0:
            w_line += f"，理论最短 TTK {min_ttk:.0f}ms"
            if domain == "target_switching" and isinstance(metrics.get("hold_ttk_ms"), (int, float)):
                w_line += f"（本局实测中位单杀 {metrics['hold_ttk_ms']:.0f}ms，差 +{metrics['hold_ttk_ms'] - min_ttk:.0f}ms）"
        lines.append(w_line)
    if sce.get("scoring_mode"):
        lines.append(f"- 计分机制(.sce)：{sce['scoring_mode']}")
    return lines


def build_unified_brief(
    run_entry: Dict[str, Any],
    all_runs: List[Dict[str, Any]],
    cache: sources.CacheIndex,
    analyses: Dict[int, Dict[str, Any]],
    trend_n: int = 6,
) -> str:
    """Build a complete <=8KB 4-domain brief for any unified RunEntry."""
    bundle = sources.load_full_run(run_entry, cache=cache)
    stats = bundle["stats"]
    analysis = bundle["analysis"]
    trace_meta = bundle["trace_meta"]
    sce_info = bundle.get("sce")
    domain = analysis["domain"]
    metrics = analysis["metrics"]
    dists = analysis["distributions"]
    ev = analysis["events_summary"]
    spm_curve = analysis.get("spm_curve")

    scenario = run_entry["scenario"]
    sc_low = scenario.strip().lower()
    target_w0 = run_entry["window_start_epoch_ms"]

    # Up to 20 preceding traced same-scenario runs for baseline
    prior_traced = [
        r for r in all_runs
        if (r["scenario"] or "").strip().lower() == sc_low
        and r["window_start_epoch_ms"] < target_w0
        and r.get("has_trace")
    ][-20:]
    sources.ensure_baseline_metrics(prior_traced, cache)

    base_rows: Dict[str, List[float]] = {}
    for pr in prior_traced:
        for k, v in (pr.get("metrics") or {}).items():
            if isinstance(v, (int, float)):
                base_rows.setdefault(k, []).append(float(v))
    baseline = {k: statistics.median(v) for k, v in base_rows.items() if v}

    # Recent trend_n runs (ensure traced ones in trend have metrics cached)
    trend_runs = [
        r for r in all_runs
        if (r["scenario"] or "").strip().lower() == sc_low
        and r["window_start_epoch_ms"] <= target_w0
    ][-trend_n:]
    sources.ensure_baseline_metrics(trend_runs, cache)

    obs = km.generate_observations(domain, metrics, baseline, ev, spm_curve=spm_curve)

    facts = stats.get("facts") or run_entry.get("facts") or {}
    kills, hits, misses = facts.get("kills"), facts.get("hits"), facts.get("misses")
    acc = (hits / (hits + misses) * 100.0) if (hits is not None and misses is not None and (hits + misses)) else None

    out = ["# AI Coach 本地教练简报（零视频 · 纯确定性计算）", ""]
    out.extend(_coach_prompt_header(domain))

    out.extend(["## 1. 本局", ""])
    id_tag = f"run:#{run_entry['seq_id']}" + (f" (AC analysis:{run_entry['ac_analysis_id']})" if run_entry.get("ac_analysis_id") else "")
    out.append(f"- 编号：{id_tag} · run_key: `{run_entry['run_key']}`")
    out.append(f"- 场景：{scenario}（{DOMAIN_CN.get(domain, domain)}）")
    out.append(f"- 完成时间：{run_entry['completed_at_local']}（局时 {run_entry['duration_ms']/1000:.0f}s）")
    hz = trace_meta.get("polling_hz")
    hz_str = f" · {trace_meta.get('sample_count', 0)} 点 ≈ {hz:.0f}Hz" if hz else ""
    out.append(f"- 数据源：{run_entry['source']}（Raw Input={'可用' + hz_str if run_entry.get('has_trace') else '无'}，Perf={'可用' if bundle['perf'] else '无'}，.sce={'可用' if sce_info else '无'}）")

    out.extend(["", "## 2. 成绩", ""])
    if kills is not None or acc is not None:
        parts = []
        if kills is not None:
            parts.append(f"击杀 {fmt_num(kills)}")
        if misses is not None:
            parts.append(f"空枪/未中 {fmt_num(misses)}")
        if acc is not None:
            parts.append(f"命中率 {acc:.1f}%")
        out.append("- " + "，".join(parts))
    s_parts = []
    if facts.get("score") is not None:
        s_parts.append(f"分数 {fmt_num(facts.get('score'))}")
    if facts.get("avg_ttk_s"):
        s_parts.append(f"平均 TTK {facts['avg_ttk_s']:.3f}s")
    if facts.get("fight_time_s"):
        s_parts.append(f"交战时长 {facts['fight_time_s']:.1f}s")
    if facts.get("overshots"):
        s_parts.append(f"总过射 {facts['overshots']}")
    if s_parts:
        out.append("- " + "，".join(s_parts))

    out.extend(["", "## 3. 运动学指标（本局 vs 同场景历史中位数）", ""])
    if metrics:
        out.append(f"历史基线：同场景前 {len(prior_traced)} 局有轨迹对局中位数" if prior_traced else "历史基线：同场景暂无足够历史轨迹对局")
        out.extend(["", "| 指标 | 本局 | 历史中位 | 偏离 | 说明 |", "|---|---|---|---|---|"])
        for key, name, desc in DOMAIN_METRICS.get(domain, METRIC_META_FLICK):
            v = metrics.get(key)
            if not isinstance(v, (int, float)):
                continue
            b = baseline.get(key)
            out.append(f"| {name} | {fmt_num(v)} | {fmt_num(b)} | {delta_label(v, b)} | {desc} |")
        if dists:
            dist_lines = []
            for k, d in list(dists.items())[:5]:
                dist_lines.append(
                    f"- {k}: p25 {fmt_num(d.get('p25'))} / 中位 {fmt_num(d.get('median'))} / "
                    f"p75 {fmt_num(d.get('p75'))} / p90 {fmt_num(d.get('p90'))} / 极值 {fmt_num(d.get('min'))}~{fmt_num(d.get('max'))}"
                )
            out.extend(["", "局内逐次分布："] + dist_lines)
    else:
        out.append("- （本局仅有游戏战绩 CSV，无鼠标 Raw Input 轨迹，跳过运动学计算）")

    out.extend(_build_spm_section(spm_curve, baseline))

    # 先把 Route 3 会话配对出来：第 4 节观察项要融合 3D 空间证据，
    # 4b 节再复用同一份配对结果，避免两次扫描得到不同会话。
    run_entry.pop("_matched_route3_key", None)
    # 旧 CSV 可能只有文件名，列表上的“保存前 60 秒”不能作为配对证据。
    estimated = run_entry["source"] == "kovaak_csv" and stats.get("stats_time_of_day_ms") is None
    r3_data, r3_lines, r3_match_key = _load_route3_telemetry_section_with_key(
        scenario, None if estimated else target_w0, all_runs,
    )
    if r3_match_key:
        run_entry["_matched_route3_key"] = r3_match_key

    out.append("")
    out.extend(_build_domain_clues(domain, ev, obs, r3_data=r3_data))

    if r3_lines:
        out.append("")
        out.extend(r3_lines)

    out.extend(["", "## 5. 证据边界", ""])
    if r3_data and _route3_is_valid_3d(r3_data):
        lims = ["route3_3d_telemetry_available（已接入本局 3D 靶面空间坐标）"]
    elif r3_data and (r3_data.get("accuracy_heatmap") or {}).get("coordinate_system") == ROUTE3_BACKFILL_COORD:
        lims = ["route3_rawinput_backfill_only（RawInput 回填会话：无 3D 靶点坐标，落点分布不可用；甩枪/平滑度指标仍有效）"]
    else:
        lims = ["target_relative_facts_unavailable（无3D靶子空间坐标，不推测准星偏离像素）"]
    if hz and hz < 250:
        lims.append(f"polling_rate_{hz:.0f}Hz（非高频硬件回报，SPARC 跨设备不可直接比）")
    if not bundle["perf"]:
        lims.append("perf_timeline_unavailable（缺少秒级事件流）")
    out.append("- " + "；".join(lims))

    out.extend(["", f"## 6. 跨局走势（同场景最近 {len(trend_runs)} 局）", ""])
    out.extend(_trend_table(domain, trend_runs))

    out.extend(["", "## 7. 场景物理参数与设备配置", ""])
    cfg = stats.get("summary") or run_entry.get("summary") or {}
    cfg_items = [
        f"{k}={cfg[k]}"
        for k in ("Sens Scale", "Horiz Sens", "Vert Sens", "DPI", "FOV", "FOVScale", "Resolution", "Avg FPS")
        if cfg.get(k)
    ]
    if cfg_items:
        out.append("- 设备配置：" + "，".join(cfg_items))
    sce_lines = _build_sce_lines(sce_info, domain, metrics)
    if sce_lines:
        out.extend(sce_lines)
    else:
        sr_txt = _scenario_reading_snippet(scenario, analyses)
        if sr_txt:
            out.append(sr_txt)

    out.extend(["", "---", "（以上全部来自本机确定性计算；本简报不含录像，如需回看关键秒数请直接在历史工具拖动。）"])
    return "\n".join(out)


# ---------------------------------------------------------------------------
# Route 3 (500Hz UE4 3D Memory Telemetry) Integration
# ---------------------------------------------------------------------------

_COACH_STATE_RELATIVE = Path("state/coach_state.json")
COACH_STATE_FILE = os.path.join(BASE_DIR, _COACH_STATE_RELATIVE)


def resolve_kovaaks_playlists_dirs() -> List[str]:
    """主目录与 Scenarios 同级，用户存档已有歌单时也同步一份。"""
    primary = Path(pp.KOVAAK_LOCAL_SCE_DIR).parent / "Playlists"
    dirs = [str(primary)]
    local = os.environ.get("LOCALAPPDATA")
    if local:
        other = Path(local) / "FPSAimTrainer" / "Saved" / "SaveGames" / "Playlists"
        if other != primary and any(p.is_file() for p in other.glob("*.json")):
            dirs.append(str(other))
    return dirs


def _validate_playlist_name(name: str) -> None:
    """歌单名必须是单个可用的 Windows 文件名，同时排除设备名与数据流。"""
    if (not isinstance(name, str) or not name.strip() or name != name.strip()
            or name.endswith(".") or ".." in name or not safe_windows_filename(name + ".json")):
        raise ValueError("歌单名必须是合法文件名，不能包含路径、设备名或 ..")


def _playlist_key_pairs(directory: Path) -> List[Tuple[str, str]]:
    pairs = [("scenario_name", "play_Count"), ("scenarioName", "playCount")]
    for path in sorted(directory.glob("*.json")):
        if not path.is_file() or path.is_symlink():
            continue
        sample = load_json(path)
        entries = sample.get("scenarioList") if isinstance(sample, dict) else None
        if isinstance(entries, list) and entries and isinstance(entries[0], dict):
            found = [pair for pair in pairs if all(k in entries[0] for k in pair)]
            if found:
                return found
    return pairs


def _prescription_items(items: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    if not isinstance(items, list) or not 1 <= len(items) <= 8:
        raise ValueError("每份处方需要 1 至 8 项练习")
    index = sce_parser.index_sce_files(refresh=True)
    normalized = []
    for i, item in enumerate(items, 1):
        if not isinstance(item, dict):
            raise ValueError(f"第 {i} 项练习应为对象")
        row = {}
        for field in ("scenario_name", "target_metric_goal", "action_cue"):
            value = item.get(field)
            if not isinstance(value, str) or not value.strip():
                raise ValueError(f"第 {i} 项缺少 {field}")
            row[field] = value.strip()
        runs = item.get("target_runs")
        if type(runs) is not int or runs < 1:
            raise ValueError(f"第 {i} 项的目标局数必须是正整数")
        row["target_runs"] = runs
        tag = item.get("physics_tag", "")
        row["physics_tag"] = tag if isinstance(tag, str) else ""
        path = index.get(row["scenario_name"].lower())
        if path:
            row["scenario_name"] = Path(path).stem
            phys = sce_parser.parse_sce_file(path)
            if phys is None:
                raise FileNotFoundError(f"本机场景文件已移除：{path}")
            row["physics_tag"] = sce_parser.format_physics_tag(phys)
        normalized.append(row)
    return normalized


def _prescription_output(root: Path, relative: Path, target: Optional[Path] = None) -> Path:
    """允许根目录别名，但解析后只能写入约定的文件，不能跟随输出文件链接。"""
    allowed = Path(os.path.realpath(root))
    if target is None:
        target = allowed / relative
    resolved = Path(os.path.realpath(target))
    if target.name != relative.name or resolved.relative_to(allowed) != relative:
        raise ValueError(f"输出路径发生重定向：{target}")
    try:
        mode = target.lstat().st_mode
    except FileNotFoundError:
        pass
    else:
        if not stat.S_ISREG(mode):
            raise ValueError(f"输出路径不是普通文件：{target}")
    return resolved


def write_kovaaks_playlist_and_prescription(
    playlist_name: str, diagnosis_focus: str, items: List[Dict[str, Any]],
    state_path: Optional[str] = None, playlists_dirs: Optional[List[str]] = None,
    coach_dir: Optional[str] = None,
) -> Dict[str, Any]:
    """按各歌单目录的原生格式写入，最后原子提交含完整历史的处方账本。"""
    _validate_playlist_name(playlist_name)
    if not isinstance(diagnosis_focus, str) or not diagnosis_focus.strip():
        raise ValueError("请填写本轮诊断焦点")
    focus = diagnosis_focus.strip()
    items = _prescription_items(items)
    dirs = resolve_kovaaks_playlists_dirs() if playlists_dirs is None else playlists_dirs
    filename = Path(playlist_name + ".json")
    paths = list(dict.fromkeys(_prescription_output(Path(d), filename) for d in dirs))
    if not paths:
        raise ValueError("未找到歌单目录")
    if state_path is None and coach_dir is None:
        state_path = COACH_STATE_FILE
    ledger = _prescription_output(
        Path(coach_dir or BASE_DIR), _COACH_STATE_RELATIVE,
        Path(state_path) if state_path is not None else None,
    )
    if ledger in paths:
        raise ValueError("歌单与处方账本不能使用同一文件")
    now = datetime.now(timezone.utc)
    created = now.isoformat(timespec="milliseconds").replace("+00:00", "Z")
    prescription = {
        "prescription_id": now.strftime("rx_%Y%m%d_%H%M%S_%f"),
        "created_at": created, "created_at_epoch_ms": int(now.timestamp() * 1000),
        "playlist_name": playlist_name, "playlist_file_path": str(paths[0]),
        "diagnosis_focus": focus, "items": items,
    }
    with _coach_state_write_lock(ledger), ExitStack() as cleanup, ExitStack() as rollback:
        staged = []
        for path in paths:
            pairs = _playlist_key_pairs(path.parent)
            scenarios = []
            for item in items:
                entry = {}
                for name_key, count_key in pairs:
                    entry[name_key] = item["scenario_name"]
                    entry[count_key] = item["target_runs"]
                scenarios.append(entry)
            payload = {
                "playlistName": playlist_name, "playlistId": 0, "authorSteamId": "",
                "authorName": "KovaaK's Telemetry AI Coach", "description": "Targeted prescription: " + focus,
                "hasOfflineScenarios": False, "scenarioList": scenarios,
            }
            backup = None
            if path.exists():
                backup = _sibling_tmp(path, cleanup)
                shutil.copyfile(path, backup)
            staged.append((path, _stage_json(path, payload, cleanup), backup))

        # 旧处方按原始对象进入历史，保留所有用户扩展字段。异常/未知版本停止。
        state = _strict_object(ledger)
        state.setdefault("schema_version", 1)
        state.setdefault("exported", {})
        state.setdefault("analyzed", {})
        if not isinstance(state["exported"], (dict, list)) or not isinstance(state["analyzed"], (dict, list)):
            raise ValueError("处方账本导出或分析记录格式异常")
        previous = state.get("active_prescription")
        if previous is not None:
            if not isinstance(previous, dict):
                raise ValueError("旧处方格式异常，保留原文件")
            history = state.setdefault("prescription_history", [])
            if not isinstance(history, list):
                raise ValueError("历史处方格式异常，保留原文件")
            history.append(previous)
        state.update(active_prescription=prescription, updated_at=created)
        pending_state = _stage_json(ledger, state, cleanup)
        for path, pending, backup in staged:
            os.replace(pending, path)
            if backup is None:
                rollback.callback(path.unlink)
            else:
                rollback.callback(os.replace, backup, path)
        os.replace(pending_state, ledger)
        rollback.pop_all()
    return {
        "status": "ok", "playlist_file_path": str(paths[0]), "playlist_file_paths": [str(p) for p in paths],
        "state_path": str(ledger), "scenario_count": len(items), "active_prescription": prescription,
    }


def _route3_session_dirs(coach_dir: Optional[str] = None) -> List[str]:
    """按优先级动态发现 Route 3 会话 JSON 目录（无个人硬编码路径）。"""
    cands: List[str] = []
    env_dir = (os.environ.get("KOVAAKS_ROUTE3_SESSIONS_DIR") or "").strip()
    if env_dir:
        cands.append(env_dir)
    coach_dir = coach_dir or BASE_DIR
    cands.append(os.path.join(coach_dir, "exported_sessions"))
    cands.append(os.path.join(os.path.dirname(coach_dir), "sessions"))
    # 通用兜底：同级工作区中任意 `<工程>/output/sessions`（遥测应用默认输出目录），
    # 便于 AI Coach 工作区与遥测工程并列存放时直接读取原始会话。
    try:
        parent = os.path.dirname(coach_dir)
        for name in os.listdir(parent):
            out_sessions = os.path.join(parent, name, "output", "sessions")
            if os.path.isdir(out_sessions):
                cands.append(out_sessions)
    except OSError:
        pass

    out: List[str] = []
    seen = set()
    for d in cands:
        if d and os.path.isdir(d):
            norm = os.path.normcase(os.path.abspath(d))
            if norm not in seen:
                seen.add(norm)
                out.append(os.path.abspath(d))
    return out


def _route3_session_key(file_path: str, data: Dict[str, Any]) -> str:
    """生成与 GUI 端 `canonical_session_key` 一致的唯一键 (`YYYY-MM-DD/file.json`)。"""
    fname = os.path.basename(file_path)
    parent_name = os.path.basename(os.path.dirname(file_path))
    if len(parent_name) == 10 and parent_name[4] == "-" and parent_name[7] == "-":
        return f"{parent_name}/{fname}"
    ts_ms = _route3_ts_to_epoch_ms((data.get("session_meta") or {}).get("timestamp_utc"))
    if ts_ms:
        # 无日期目录的旧报告也按 GUI 的本机自然日归档。
        try:
            day = datetime.fromtimestamp(ts_ms / 1000.0).strftime("%Y-%m-%d")
        except (OverflowError, OSError, ValueError):
            return fname
        return f"{day}/{fname}"
    return fname


def _ledger_key(key: str) -> str:
    """与 GUI 一致，保留历史相对路径中紧邻文件名的日期。"""
    parts = key.strip().replace("\\", "/").rsplit("/", 2)
    if len(parts) >= 2 and re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", parts[-2]):
        return "/".join(parts[-2:])
    return parts[-1]


def _is_route3_key_analyzed(session_key: str, analyzed_keys: set) -> bool:
    """与 GUI 的 LedgerLookup::get 一致：带日期键只匹配同日或无日期历史裸键。"""
    lk = _ledger_key(session_key)
    return lk in analyzed_keys or os.path.basename(lk) in analyzed_keys


def _find_unmarked_route3_keys_for_runs(
    matches: List[Dict[str, Any]],
    all_runs: List[Dict[str, Any]],
    analyzed_keys: Optional[set] = None,
) -> List[str]:
    """查找与指定全源对局双向唯一匹配、但尚未在 coach_state.json 标记的 Route 3 session_key。

    过滤合成测试报告，但保留缺帧报告（GUI 列表同样会展示缺帧局并读取其分析状态）。
    """
    if not matches:
        return []
    if analyzed_keys is None:
        state = read_coach_state()
        analyzed_keys = {_ledger_key(key) for key in state.get("analyzed", {})}

    # 仅在相同时间戳内做原有的整条记录相等检查，兼容传入副本和重复 run_key。
    target_by_scenario: Dict[str, Dict[int, List[Dict[str, Any]]]] = {}
    for run in matches:
        scen = (run.get("scenario") or "").strip().lower()
        w0 = run.get("window_start_epoch_ms")
        if scen and w0 is not None:
            target_by_scenario.setdefault(scen, {}).setdefault(w0, []).append(run)
    if not target_by_scenario:
        return []

    index = _run_time_index(all_runs, target_by_scenario)

    keys_by_run: Dict[Any, set] = {}
    for fp, data in _iter_route3_reports(_route3_session_dirs()):
        meta = data.get("session_meta") or {}
        if meta.get("scenario_hash") in ROUTE3_SYNTHETIC_HASHES:
            continue
        scen = (meta.get("scenario_name") or "").strip().lower()
        if scen not in target_by_scenario:
            continue
        start_ms = _route3_ts_to_epoch_ms(meta.get("timestamp_utc"))
        if not start_ms:
            continue
        matched_run = _unique_run_in_window(index, scen, start_ms)
        if matched_run is None:
            continue
        rk = matched_run.get("run_key")
        if not rk or matched_run not in target_by_scenario[scen].get(matched_run["window_start_epoch_ms"], ()):
            continue
        skey = _route3_session_key(fp, data)
        keys_by_run.setdefault(rk, set()).add(skey)

    unmarked = set()
    for skeys in keys_by_run.values():
        if len(skeys) != 1:
            continue
        skey = next(iter(skeys))
        if not _is_route3_key_analyzed(skey, analyzed_keys):
            unmarked.add(skey)
    return sorted(unmarked)


def _report_paths(root: str) -> Iterator[str]:
    """允许根目录别名，但不跟随其下的链接或 Windows 联接点。"""
    for folder, dirs, files in os.walk(root):
        # Python 3.8 os.walk does not treat Windows junctions as symlinks.
        real = os.path.realpath(folder)
        dirs[:] = [name for name in dirs if not name.startswith(".")
                   and os.path.normcase(os.path.realpath(os.path.join(folder, name)))
                   == os.path.normcase(os.path.join(real, name))]
        for name in files:
            if name.startswith(".") or not name.lower().endswith(".json"):
                continue
            path = os.path.join(folder, name)
            if not os.path.islink(path):
                yield path


def _collect_unmarked_exported_keys(analyzed_keys: Optional[set] = None) -> List[str]:
    """只读检查 exported_sessions/ 中尚未在 state/coach_state.json 标记的 session_key。"""
    exp_dir = os.path.join(BASE_DIR, "exported_sessions")
    if not os.path.isdir(exp_dir):
        return []
    if analyzed_keys is None:
        state = read_coach_state()
        analyzed_keys = {_ledger_key(key) for key in state.get("analyzed", {})}

    manifest_path = os.path.join(exp_dir, "manifest.json")
    manifest_allowed_files: Optional[set] = None
    manifest_keys: Dict[str, Optional[str]] = {}
    if os.path.isfile(manifest_path):
        mf = _strict_object(Path(manifest_path))
        if isinstance(mf, dict) and isinstance(mf.get("sessions"), list) and all(isinstance(item, dict) for item in mf["sessions"]):
            manifest_allowed_files = set()
            for item in mf["sessions"]:
                rel_file = item.get("exported_rel_path") or item.get("file")
                if rel_file:
                    rel_norm = os.path.normpath(os.path.join(BASE_DIR, str(rel_file)))
                    norm = os.path.normcase(rel_norm)
                    manifest_allowed_files.add(norm)
                    key = item.get("session_key")
                    manifest_keys[norm] = (
                        _ledger_key(key)
                        if isinstance(key, str) and key.strip() and norm not in manifest_keys
                        else None
                    )

    unmarked = set()
    for fp in _report_paths(exp_dir):
        if os.path.basename(fp).lower() == "manifest.json" or fp.lower().endswith(".replay.json"):
            continue
        norm_fp = os.path.normcase(os.path.normpath(fp))
        if manifest_allowed_files is not None and norm_fp not in manifest_allowed_files:
            continue
        known = manifest_keys.get(norm_fp)
        if known:
            if not _is_route3_key_analyzed(known, analyzed_keys):
                unmarked.add(known)
            continue
        data = load_json(fp, None)
        if not _route3_report_shape(data):
            continue
        meta = data.get("session_meta") or {}
        if meta.get("scenario_hash") in ROUTE3_SYNTHETIC_HASHES:
            continue
        skey = _route3_session_key(fp, data)
        if not _is_route3_key_analyzed(skey, analyzed_keys):
            unmarked.add(skey)
    return sorted(unmarked)


def _analyzed_records(value: Any) -> Dict[str, Any]:
    """读取 GUI 也接受的历史格式；无法识别时绝不把原账本当空文件写回。"""
    records: Dict[str, Any] = {}

    def add(key: str, record: Any) -> None:
        if not isinstance(key, str) or not key.strip():
            raise ValueError("教练账本含无效的对局标识")
        key = key.strip().replace("\\", "/")
        if isinstance(record, dict):
            if any(f in record and not isinstance(record[f], str) for f in ("summary", "analyzed_at")):
                raise ValueError("教练账本分析字段格式异常")
            records[key] = record
        elif isinstance(record, str):
            records[key] = {"summary": record}
        elif record is True:
            records.setdefault(key, {})
        elif record is not False:
            raise ValueError("教练账本含无法识别的分析记录")

    if isinstance(value, dict):
        for key, record in value.items():
            add(key, record)
    elif isinstance(value, list):
        for item in value:
            if isinstance(item, str):
                add(item, True)
            elif isinstance(item, dict):
                add(item.get("session_key") or item.get("key") or item.get("file_name"), item)
            else:
                raise ValueError("教练账本含无法识别的分析记录")
    else:
        raise ValueError("教练账本分析记录必须是对象或数组")
    return records


def read_coach_state() -> Dict[str, Any]:
    st = _strict_object(Path(COACH_STATE_FILE))
    if not isinstance(st.get("exported", {}), (dict, list)):
        raise ValueError("教练账本导出记录格式异常")
    st.setdefault("schema_version", 1)
    st.setdefault("updated_at", "")
    st.setdefault("exported", {})
    analyzed = _analyzed_records(st.get("analyzed", {}))
    for key, record in _analyzed_records(st.pop("analyzed_files", {})).items():
        current = analyzed.setdefault(key, record)
        if current is not record:
            for field, value in record.items():
                current.setdefault(field, value)
    st["analyzed"] = analyzed
    return st


def mark_coach_state_analyzed(session_keys: List[str], summary: str = "", *, sync_runs: bool = True) -> Tuple[int, int]:
    """将已分析对局的 session_key 回写至 state/coach_state.json 与 manifest.json，供 GUI 点亮「已分析」。

    返回 `(本次新增标记局数, 累计已分析总览局数)`。
    """
    if sync_runs and session_keys:
        read_state()  # 避免明知旧版复盘账本损坏仍推进另一账本。
    with _coach_state_write_lock(Path(COACH_STATE_FILE)):
        result = _mark_coach_state_analyzed(session_keys, summary)
    if sync_runs and session_keys:
        # 手动标记也按实际报告时间回写，不能把复制文件的时间当成对局时间。
        wanted = {_ledger_key(key) for key in session_keys}
        starts = []
        for root in _route3_session_dirs():
            for fp in _report_paths(root):
                if os.path.basename(fp) not in wanted and _route3_session_key(fp, {}) not in wanted:
                    continue
                data = load_json(fp)
                if not _route3_report_shape(data):
                    continue
                meta = data["session_meta"]
                ts = _route3_ts_to_epoch_ms(meta.get("timestamp_utc"))
                if ts and meta.get("scenario_name"):
                    starts.append((meta["scenario_name"], ts))
        if starts:
            mark_analyzed_state(run_ts=max(ts for _, ts in starts), route3_starts=starts)
    return result


def _mark_coach_state_analyzed(session_keys: List[str], summary: str) -> Tuple[int, int]:
    cleaned = [k.strip().replace("\\", "/") for k in session_keys if k and k.strip()]
    st = read_coach_state()
    analyzed_map = st["analyzed"]
    if not cleaned:
        return 0, len(analyzed_map)
    manifest_path = Path(BASE_DIR) / "exported_sessions" / "manifest.json"
    manifest = _strict_object(manifest_path)
    if "sessions" in manifest and (not isinstance(manifest["sessions"], list)
                                   or any(not isinstance(item, dict) and (not isinstance(item, str) or not item.strip()) for item in manifest["sessions"])):
        raise ValueError("导出清单格式异常，保留原文件")
    for item in manifest.get("sessions", []):
        if isinstance(item, dict):
            if not any(isinstance(item.get(k),str) and item[k].strip()
                       for k in ("session_key","exported_rel_path","file")) or any(
                    item.get(k) is not None and not isinstance(item[k],str)
                    for k in ("session_key","scenario_name","date_day","exported_rel_path","replay_rel_path",
                              "replay_tier","exported_at","analyzed_at","summary","file")) or (
                    item.get("analyzed") is not None and type(item["analyzed"]) is not bool):
                raise ValueError("导出清单已有记录字段异常，保留原文件")
    ledger_path = Path(COACH_STATE_FILE)
    raw = _strict_object(ledger_path)
    # 旧格式归一化可能折叠标识或 false 标记；保存精确原字节，便于恢复。
    if ledger_path.exists() and ("analyzed_files" in raw or
            isinstance(raw.get("analyzed"), list) or
            any(not isinstance(v, dict) or k.strip().replace("\\", "/") != k
                for k, v in (raw.get("analyzed") or {}).items())):
        import hashlib
        old = ledger_path.read_bytes()
        backup = ledger_path.parent / "legacy_backups" / ("coach_state." + hashlib.sha256(old).hexdigest() + ".json.bak")
        backup.parent.mkdir(parents=True, exist_ok=True)
        if backup.exists():
            if backup.read_bytes() != old:
                raise ValueError("旧账本备份冲突")
        else:
            with ExitStack() as cleanup:
                tmp = _sibling_tmp(backup, cleanup)
                tmp.write_bytes(old)
                os.replace(tmp, backup)
    now_iso = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    newly_marked = 0
    for key in cleaned:
        prev = analyzed_map.get(key) if isinstance(analyzed_map.get(key), dict) else None
        if prev is None and key not in analyzed_map:
            newly_marked += 1
        prev_dict = prev if prev is not None else {}
        analyzed_map[key] = {
            **prev_dict,
            "analyzed_at": now_iso,
            "summary": summary.strip() if summary and summary.strip() else prev_dict.get("summary", ""),
        }
    st["updated_at"] = now_iso
    os.makedirs(os.path.dirname(COACH_STATE_FILE), exist_ok=True)
    # 先准备派生清单，最后才发布真正决定待办状态的 coach_state.json。
    changed = False
    if isinstance(manifest, dict) and isinstance(manifest.get("sessions"), list):
        updates = {_ledger_key(k): analyzed_map[k] for k in cleaned}
        changed = False
        for item in manifest["sessions"]:
            if not isinstance(item, dict):
                continue
            sk = str(item.get("session_key") or "").strip().replace("\\", "/")
            rel = str(item.get("exported_rel_path") or "").strip().replace("\\", "/")
            key = _ledger_key(sk)
            if "/" not in key and rel:
                key = _ledger_key(rel)
            record = updates.get(key) or updates.get(os.path.basename(key))
            if record:
                item.update(analyzed=True, analyzed_at=now_iso, summary=record["summary"])
                changed = True
        if changed:
            manifest["updated_at"] = now_iso

    with ExitStack() as cleanup:
        ledger_tmp = _stage_json(ledger_path, st, cleanup)
        if changed:
            # 两份新文件和恢复副本在第一次替换前全部写好；清单写失败不会消耗待办。
            manifest_tmp = _stage_json(manifest_path, manifest, cleanup)
            restore_tmp = _sibling_tmp(manifest_path, cleanup)
            restore_tmp.write_bytes(manifest_path.read_bytes())
            os.replace(manifest_tmp, manifest_path)
            try:
                os.replace(ledger_tmp, ledger_path)
            except OSError:
                # 账本失败时尽力恢复派生清单的原字节；若外部程序同时锁住清单，
                # GUI/CLI 仍按未推进的权威账本筛选，普通重试可继续修复。
                try:
                    os.replace(restore_tmp, manifest_path)
                except OSError as restore_error:
                    print(f"恢复导出清单失败，请重试：{restore_error}", file=sys.stderr)
                raise
        else:
            os.replace(ledger_tmp, ledger_path)

    return newly_marked, len(analyzed_map)


def collect_route3_keys_in_dir(root_dir: str) -> List[str]:
    """递归收集指定目录下的全部 Route 3 会话 `session_key`（去重、排除 manifest.json）。"""
    if not root_dir or not os.path.isdir(root_dir):
        return []
    keys: List[str] = []
    seen = set()
    for fp in sorted(_report_paths(root_dir)):
        if os.path.basename(fp).lower() == "manifest.json" or fp.lower().endswith(".replay.json"):
            continue
        data = load_json(fp, None)
        if not _route3_report_shape(data):
            continue
        skey = _route3_session_key(fp, data)
        if skey not in seen:
            seen.add(skey)
            keys.append(skey)
    return keys


def _route3_ts_to_epoch_ms(ts: Any) -> Optional[int]:
    """把 session_meta.timestamp_utc 解析为 Unix 毫秒。

    兼容三种历史格式：ISO-8601 UTC 字符串（新契约）、纯数字毫秒字符串
    （旧 .perf 直写）、数字+Z 的秒级兜底字符串；小于 1e11 的数值按秒解释。
    解析失败返回 None；文件 mtime 可用于列表排序，不能用于配对或回写。
    """
    if ts is None or isinstance(ts, bool):
        return None
    if isinstance(ts, (int, float)):
        if not 0 <= ts < 2**64:
            return None
        return int(ts * 1000 if ts < 100_000_000_000 else ts)
    if not isinstance(ts, str):
        return None
    s = ts.strip()
    core = s[:-1] if s.endswith(("Z", "z")) else s
    if core and core.isascii() and core.isdigit():
        core = core.lstrip("0") or "0"
        if len(core) > 20:
            return None
        v = int(core)
        if v >= 2**64:
            return None
        return v if v >= 100_000_000_000 else v * 1000
    dt = _parse_iso_datetime(s)
    if dt is None:
        return None
    delta = dt - datetime(1970, 1, 1, tzinfo=timezone.utc)
    return (delta.days * 86400 + delta.seconds) * 1000 + delta.microseconds // 1000


def _route3_peer_stats(target: Dict[str, Any]) -> Dict[str, Any]:
    """取本局之前、同场景最近 ≤20 局有效 3D 会话的中位数，作为本局空间证据的参照。

    只统计 `_route3_is_valid_3d` 为真的会话，因此 RawInput 回填的占位 0.0 与合成
    演示数据不会进入参照系；跟靶增益额外要求 `tracking_analysis.applicable`
    为真，避免把不适用场景的 0.0 当成“增益很低”。
    """
    meta = target.get("session_meta") or {}
    name = (meta.get("scenario_name") or "").strip().lower()
    cur_ts = _route3_ts_to_epoch_ms(meta.get("timestamp_utc"))
    peers: List[Dict[str, Any]] = []
    if name and cur_ts is not None:
        for _ts, d in _collect_route3_sessions():
            m = d.get("session_meta") or {}
            if (m.get("scenario_name") or "").strip().lower() != name:
                continue
            # 列表排序允许用文件 mtime 兜底；它不能证明游玩先后。
            peer_ts = _route3_ts_to_epoch_ms(m.get("timestamp_utc"))
            if peer_ts is None or peer_ts >= cur_ts:
                continue
            if not _route3_is_valid_3d(d):
                continue
            peers.append(d)
    peers = peers[-20:]

    def med(vals: List[Any]) -> Optional[float]:
        nums = [float(v) for v in vals if _finite_number(v)]
        return statistics.median(nums) if nums else None

    hms = [(d.get("accuracy_heatmap") or {}) for d in peers]
    cds = [((d.get("smoothness_and_mechanics") or {}).get("click_disturbance") or {}) for d in peers]
    trs = [(d.get("tracking_analysis") or {}) for d in peers]
    return {
        "count": len(peers),
        "hit_u": med([(h.get("hit_centroid") or {}).get("u") for h in hms]),
        "hit_v": med([(h.get("hit_centroid") or {}).get("v") for h in hms]),
        "drift": med([c.get("avg_pre_click_12ms_drift_norm") for c in cds]),
        "gain": med([_tracking_gain(t) for t in trs]),
    }


def _route3_spatial_obs(data: Dict[str, Any]) -> List[Dict[str, Any]]:
    return _classify_spatial_observations(data, _route3_peer_stats)


def _iter_route3_reports(session_dirs: List[str]) -> Iterator[Tuple[str, Dict[str, Any]]]:
    """逐份读取主报告，原始对局与导出副本按同一会话键只计一次。"""
    seen_files = set()
    for base_dir in session_dirs:
        for fp in _report_paths(base_dir):
            fname = os.path.basename(fp)
            if fname.lower() == "manifest.json" or fname.lower().endswith(".replay.json"):
                continue
            dedup_key = _route3_session_key(fp, {})
            if dedup_key in seen_files:
                continue
            data = load_json(fp)
            if not _route3_report_shape(data) or data.get("schema_version") != "1.0.0":
                continue
            key = _route3_session_key(fp, data)
            if key not in seen_files:
                seen_files.add(key)
                yield fp, data


def local_scenario_catalog(
    query: str = "", archetype: str = "", limit: int = 50, coach_dir: Optional[str] = None,
) -> List[Dict[str, Any]]:
    """汇总真实 Route 3 局数，再与本机实际安装的 .sce 文件关联。"""
    if archetype and archetype not in sce_parser.PHYSICS_ARCHETYPES:
        raise ValueError("未知物理机制：" + archetype)
    if coach_dir is None and Path(BASE_DIR).parts[-2:] == ("assets", "ai_coach_template"):
        coach_dir = str(Path(BASE_DIR).parents[1] / "output" / "ai coach")
    counts: Counter = Counter()
    for _, data in _iter_route3_reports(_route3_session_dirs(coach_dir)):
        meta = data.get("session_meta") or {}
        name = meta.get("scenario_name")
        if isinstance(name, str) and name.strip() and meta.get("scenario_hash") not in ROUTE3_SYNTHETIC_HASHES:
            counts[name] += 1
    return sce_parser.build_local_scenario_catalog(counts, query, archetype, limit)


def _collect_route3_sessions_with_paths() -> List[Tuple[int, str, Dict[str, Any]]]:
    """只读扫描全部 Route 3 会话 JSON，返回按开始时间升序的 (毫秒时间戳, 文件路径, 数据)。"""
    out: List[Tuple[int, str, Dict[str, Any]]] = []
    for fp, data in _iter_route3_reports(_route3_session_dirs()):
        ts = _route3_ts_to_epoch_ms((data.get("session_meta") or {}).get("timestamp_utc"))
        if ts is None:
            try:
                ts = int(os.path.getmtime(fp) * 1000)
            except OSError:
                ts = 0
        out.append((ts, fp, data))
    out.sort(key=lambda x: x[0])
    return out


def _collect_route3_sessions() -> List[Tuple[int, Dict[str, Any]]]:
    """只读扫描全部 Route 3 会话 JSON，返回按开始时间升序的 (毫秒时间戳, 数据)。"""
    return [(ts, data) for ts, _fp, data in _collect_route3_sessions_with_paths()]


def _is_safe_replay_sidecar_name(name: str) -> bool:
    return safe_windows_filename(name) and ".." not in name


def _resolve_file_within_dir(cand_path: str, base_dir: str) -> Optional[str]:
    try:
        base_real = os.path.realpath(base_dir)
        cand_real = os.path.realpath(cand_path)
        if os.path.normcase(os.path.commonpath([base_real, cand_real])) != os.path.normcase(base_real):
            return None
        if os.path.isfile(cand_real):
            return cand_real
    except (OSError, ValueError):
        return None
    return None


def _resolve_route3_replay_sidecar_path(report_fp: str, replay_name: Any) -> Optional[str]:
    if not isinstance(replay_name, str) or not replay_name.strip():
        return None
    clean = replay_name.strip()
    if clean != replay_name or not clean.endswith(".replay.json") or not _is_safe_replay_sidecar_name(clean):
        return None
    report_dir = os.path.dirname(os.path.abspath(report_fp))
    cand1 = _resolve_file_within_dir(os.path.join(report_dir, clean), report_dir)
    if cand1:
        return cand1
    # 回退到 ../sessions/<date>/ 同名侧车（兼容旧版导出未复制侧车的情形）
    parent_day = os.path.basename(report_dir)
    for sdir in _route3_session_dirs():
        if _is_safe_replay_sidecar_name(parent_day):
            cand2 = _resolve_file_within_dir(os.path.join(sdir, parent_day, clean), sdir)
            if cand2:
                return cand2
        cand3 = _resolve_file_within_dir(os.path.join(sdir, clean), sdir)
        if cand3:
            return cand3
    return None


def _load_matching_route3_replay(rep_path: str, meta: Dict[str, Any]) -> Optional[Dict[str, Any]]:
    """旧导出未嵌入摘要时，按与 Rust/MCP 相同的本局身份核对侧车。"""
    data = load_json(rep_path)
    if not isinstance(data, dict):
        return None
    start = _route3_ts_to_epoch_ms(meta.get("timestamp_utc"))
    replay_start = data.get("session_start_utc_ms")
    scenario = meta.get("scenario_name")
    frames = data.get("frames")
    duration = data.get("duration_ms")
    if (data.get("replay_version") != "1.0.0"
            or not isinstance(scenario, str) or not scenario.strip()
            or data.get("scenario_name") != scenario
            or start is None or type(replay_start) is not int or replay_start != start
            or not isinstance(frames, list) or len(frames) < 2
            or type(duration) is not int or not 0 < duration <= 3_600_000):
        return None
    return data


def _render_route3_replay_section(best_fp: str, best_data: Dict[str, Any]) -> List[str]:
    meta = best_data.get("session_meta") or {}
    lines: List[str] = []
    explicit_tier = (os.environ.get("KOVAAKS_REPLAY_TIER_EXPLICIT") or "").strip().upper()
    exported_tier = str(best_data.get("export_replay_tier") or "").strip().upper()
    effective_tier = (
        explicit_tier
        if explicit_tier in ("L1", "L2", "L3")
        else (exported_tier if exported_tier in ("L1", "L2", "L3") else "L2")
    )
    if exported_tier in ("L1", "L2", "L3"):
        override_note = (
            f"（当前命令行覆盖：{effective_tier}）" if effective_tier != exported_tier else ""
        )
        lines.append(f"- 导出回放档位：`{exported_tier}`{override_note}")

    replay_name = best_data.get("replay_file")
    embedded_digest = best_data.get("replay_ai_digest")
    digest_status = best_data.get("replay_digest_status")
    if digest_status in ("omitted_tier1", "unavailable_sidecar_missing_or_corrupt"):
        embedded_digest = None
    if (effective_tier == "L3" and exported_tier == "L2" and not replay_name
            and isinstance(embedded_digest, str) and embedded_digest.strip()):
        lines.append("- 本次导出仅含 L2 摘要。查看 L3 轨迹需从原始对局重新导出。")
        effective_tier = "L2"
    if effective_tier == "L1":
        lines.append("- 回放侧车：已按一档（L1 省流）省略逐发与微回放")
    elif isinstance(embedded_digest, str) and embedded_digest.strip() and (
        effective_tier == "L2" or exported_tier == "L3"
    ):
        lines.append(
            f"- 回放微距摘要（已按 `{effective_tier}` 预投影嵌入，零额外侧车读取开销）："
        )
        for dl in embedded_digest.strip().splitlines():
            # Rust 导出的中英文 L3 摘要均以全程轨迹收尾。显式降档时保留前面的 L2 内容。
            if effective_tier == "L2" and dl.lstrip().startswith(("- 三档专属 ·", "- Tier 3 Exclusive ·")):
                break
            lines.append(f"  {dl}" if dl else "")
    elif replay_name:
        rep_path = _resolve_route3_replay_sidecar_path(best_fp, replay_name)
        replay = _load_matching_route3_replay(rep_path, meta) if rep_path else None
        digest = None
        if replay is not None:
            try:
                digest = _format_route3_replay_digest_lines(
                    replay, tier=effective_tier, is_beam=_route3_is_beam_like(best_data)
                )
            except (TypeError, ValueError, OverflowError, IndexError, KeyError):
                # 可选的旧侧车局部损坏时，仍然保留主报告与同批其他对局。
                pass
        if digest is not None:
            lines.append(
                f"- 回放侧车：`{replay_name}`（按 `{effective_tier}` 提取节奏与关键微回放）"
            )
            lines.extend(digest)
        else:
            lines.append(f"- 回放侧车：`{replay_name}`（缺失、格式无效或与本局不匹配，已忽略）")
    elif digest_status == "unavailable_sidecar_missing_or_corrupt":
        lines.append("- 回放侧车：导出时缺失、损坏或与本局不匹配，已忽略")
    else:
        lines.append("- 回放侧车：无（离线回填 / 旧版本会话 / 采集时禁用回放）")

    return lines


def _render_route3_telemetry_section(
    best_fp: str,
    best_data: Dict[str, Any],
    compact: bool = False,
) -> List[str]:
    """将单份 Route 3 会话 JSON 渲染为 `## 4b.` 3D 靶面与回放微距诊断段落。"""
    meta = best_data.get("session_meta") or {}
    ic = meta.get("integrity_check") or {}
    hm = best_data.get("accuracy_heatmap") or {}
    fk = best_data.get("flick_kinetics") or {}
    rf = best_data.get("reaction_time_funnel_ms") or {}
    tr = best_data.get("tracking_analysis") or {}
    sm = best_data.get("smoothness_and_mechanics") or {}
    sw = best_data.get("target_switching") or {}
    segs = best_data.get("intra_run_fatigue_segments") or []

    hc = hm.get("hit_centroid") or {}
    mc = hm.get("miss_centroid") or {}
    rz = hm.get("radial_zone_pct") or {}
    lc = fk.get("initial_landing_classification_pct") or {}
    cd = sm.get("click_disturbance") or {}

    valid_3d = _route3_is_valid_3d(best_data)
    coord = hm.get("coordinate_system") or "unknown"
    lines = [
        "## 4b. 3D 靶面与动作遥测（Route 3）",
        "",
    ]
    rates = []
    for key, label in (("sampling_rate_hz", "内存"), ("raw_input_rate_hz", "RawInput")):
        hz = meta.get(key)
        if isinstance(hz, (int, float)) and hz > 0:
            rates.append(f"{label} ≈ {hz:.0f}Hz")
    if rates:
        lines.append("- 本局采样率：" + " · ".join(rates))
    if valid_3d:
        lines.append(f"- 数据模式：实机 3D 遥测（{coord}）")
    elif coord == "backfilled_rawinput_only_no_3d_target_pos":
        lines.append(
            f"- 数据模式：RawInput 离线回填（{coord}）——无 3D 靶点坐标，"
            "落点分布/质心/径向占比均为 0.0 占位，不得解读为靶心命中；"
            "下方甩枪/反应/平滑度指标仍由真实鼠标轨迹解算，继续有效"
        )
    else:
        ic_incomplete = bool(ic.get("incomplete_frame_data"))
        ic_fired_off = ic.get("official_shots_fired") or 0
        ic_fired_tel = ic.get("telemetry_shots_fired") or 0
        ic_hit_off = ic.get("official_shots_hit") or 0
        ic_hit_tel = ic.get("telemetry_shots_hit") or 0
        lines.append(
            f"- 数据模式：3D 遥测对账不完整（{coord}，非 RawInput 回填；"
            f"incomplete_frame_data={ic_incomplete}, fired={ic_fired_tel}/{ic_fired_off}, "
            f"hit={ic_hit_tel}/{ic_hit_off}）——存在漏帧或计数不一致，需先排查采集完整性"
        )

    # Task I/J 新增契约：主目标碰撞体形态、场景预算与实际时长、回放侧车
    try:
        kind_val = int(hm.get("primary_collider_kind"))
    except (TypeError, ValueError):
        kind_val = -1
    kind_label = {0: "球体 (Sphere)", 1: "胶囊柱体 (Capsule)", 2: "盒体 (Box)"}.get(
        kind_val, "未知 (Unknown)"
    )
    try:
        aspect_val = float(hm.get("primary_target_aspect") or 0.0)
    except (TypeError, ValueError):
        aspect_val = 0.0
    if aspect_val > 0.01:
        healed_note = ""
        if kind_val == 1 and aspect_val < 1.0:
            healed_note = (
                f"（旧存档未自愈，按 Task I/J 口径总半高应为 {min(1.0 + aspect_val, 5.0):.2f}；"
                "重新导出后自动修正）"
            )
        lines.append(
            f"- 主目标几何：{kind_label} · 纵横比 aspect={aspect_val:.2f}"
            f"（半高/水平半宽，1.0 = 球体或立方体）{healed_note}"
        )
    else:
        lines.append(
            f"- 主目标几何：{kind_label} · 纵横比未采集"
            "（旧版存档或本局无目标样本，渲染层回退 1.0）"
        )

    try:
        budget_val = float(meta.get("scenario_budget_sec") or 0.0)
    except (TypeError, ValueError):
        budget_val = 0.0
    dur_val = meta.get("duration_sec")
    if budget_val > 0.01:
        lines.append(
            f"- 场景预算与实际时长：`.perf` 场景预算 {budget_val:.1f}s · "
            f"本局有效采集 {fmt_num(dur_val)}s（已按 Stats 实测裁掉赛前菜单，不得把预算当实际时长）"
        )
    else:
        lines.append(
            f"- 场景预算与实际时长：本局有效采集 {fmt_num(dur_val)}s"
            "（旧存档无预算标注或预算与实测一致）"
        )

    if compact:
        lines.append(f"- 回放：导出档位 {best_data.get('export_replay_tier') or '未标注'}；"
                     "普通摘要未读取侧车/轨迹，按实际证据需要再查（档位未改变）。")
    else:
        lines.extend(_render_route3_replay_section(best_fp, best_data))

    comp_f = ic.get("opening_baseline_compensated_fired") or 0
    comp_h = ic.get("opening_baseline_compensated_hit") or 0
    comp_note = f"（含开局盲窗基线补偿 +{comp_f}/+{comp_h}）" if (comp_f > 0 or comp_h > 0) else ""
    lines.append(
        f"- 对账校验：perf_matched={ic.get('perf_file_matched')}（官方 {ic.get('official_shots_hit')}/{ic.get('official_shots_fired')} vs 遥测 {ic.get('telemetry_shots_hit')}/{ic.get('telemetry_shots_fired')}{comp_note}）"
    )
    if valid_3d:
        lines.append(
            f"- 靶面落点分布（归一化半径 R=1.0）：命中质心 (u={fmt_num(hc.get('u'))}, v={fmt_num(hc.get('v'))}) · 脱靶质心 (u={fmt_num(mc.get('u'))}, v={fmt_num(mc.get('v'))})"
        )
        lines.append(
            f"  - 径向环占比：靶心(0~0.33R) {fmt_num(rz.get('bullseye_0_to_0.33'))}% / 内环(0.33~0.66R) {fmt_num(rz.get('inner_ring_0.33_to_0.66'))}% / 边缘(0.66~1.0R) {fmt_num(rz.get('outer_edge_0.66_to_1.0'))}% / 近距脱靶(1.0~1.5R) {fmt_num(rz.get('near_miss_1.0_to_1.5'))}% / 远距脱靶(>1.5R) {fmt_num(rz.get('far_miss_gt_1.5'))}%"
        )
    avg_ang_v = float(sm.get("avg_angular_velocity_deg_s") or 0.0)
    max_ang_v = float(sm.get("max_angular_velocity_deg_s") or 0.0)
    if avg_ang_v > 0.05 or max_ang_v > 0.05:
        lines.append(
            f"- 准心移动角速度：平均 {avg_ang_v:.1f} °/s · 最高 {max_ang_v:.1f} °/s"
        )
    if _route3_is_continuous_tracking(best_data):
        lines.extend([
            f"- 平滑度与稳定性：LDLJ={fmt_num(sm.get('log_dimensionless_jerk_avg'))} · 8-25Hz高频运动功率比={fmt_num(sm.get('high_freq_tremor_8_25hz_power_ratio'))}",
            "- 采样说明：连续光束跟靶场景（按住左键持续射击），不适用单发点击反应漏斗与点击前牵拉指标",
        ])
    elif _route3_is_beam_like(best_data):
        lines.extend([
            f"- 平滑度与稳定性：LDLJ={fmt_num(sm.get('log_dimensionless_jerk_avg'))} · 8-25Hz高频运动功率比={fmt_num(sm.get('high_freq_tremor_8_25hz_power_ratio'))}",
            f"- 转火停火迟滞：avg_overkill_stop_delay={fmt_num(sw.get('avg_overkill_stop_delay_ms'))}ms",
            "- 采样说明：光束扫掠/转火会话（非单发点击），不适用单发甩枪着陆、四段反应漏斗与点击前牵拉指标",
        ])
    else:
        lines.extend([
            f"- 甩枪着陆分解（共 {fk.get('total_flicks_analyzed', 0)} 次）：一步到位 {fmt_num(lc.get('on_target_initial'))}% / 过冲(Overshoot) {fmt_num(lc.get('overshoot'))}%（均幅 {fmt_num(fk.get('avg_overshoot_magnitude_deg'))}°） / 不足(Undershoot) {fmt_num(lc.get('undershoot'))}%（均幅 {fmt_num(fk.get('avg_undershoot_magnitude_deg'))}°）",
            f"- 四段式反应漏斗：视觉确认(TTFM) {fmt_num(rf.get('ttfm_visual_confirmation_avg'))}ms → 主甩枪 {fmt_num(rf.get('primary_flick_transit_avg'))}ms → 微调确认 {fmt_num(rf.get('micro_correction_avg'))}ms → 扳机延迟 {fmt_num(rf.get('trigger_confirmation_delay_avg'))}ms（总计 {fmt_num(rf.get('total_ttfs_avg'))}ms）",
            f"- 平滑度与点击手部扰动：LDLJ={fmt_num(sm.get('log_dimensionless_jerk_avg'))} · 8-25Hz高频运动功率比={fmt_num(sm.get('high_freq_tremor_8_25hz_power_ratio'))} · 点击前12ms牵拉偏移={fmt_num(cd.get('avg_pre_click_12ms_drift_norm'))}R（伴随偏移的标记脱靶 {cd.get('click_tension_induced_misses_count', 0)} 次，主导方向 {cd.get('dominant_pull_direction', 'none')}）",
            f"- 转火效率：路径直度 {fmt_num(sw.get('avg_path_efficiency_ratio'))} · 停火迟滞 {fmt_num(sw.get('avg_overkill_stop_delay_ms'))}ms · 最近邻目标选择最优率 {fmt_num(sw.get('nearest_neighbor_selection_optimality_pct'))}%",
        ])
    if tr.get("applicable"):
        lines.append(
            f"- 跟靶同步动力学：速度匹配增益(Gain)={fmt_num(_tracking_gain(tr))} · "
            f"变向反应延迟={fmt_num(_reversal_latency(tr), 'ms')} · 稳态误差RMSE={fmt_num(tr.get('steady_state_rmse_deg'), '°')} · "
            f"在靶时长占比={fmt_num(tr.get('time_on_target_pct'), '%')} · 最长不脱靶={_fmt_streak_ms(tr.get('max_on_target_streak_ms'))}"
        )
    # Task I/J 新增契约：跟枪八方向最弱扇区与 2D 靶面停留密度峰值格
    dir8 = tr.get("directional_8way") if isinstance(tr.get("directional_8way"), dict) else {}
    valid_sectors = [
        (name, stat)
        for name, stat in dir8.items()
        if isinstance(stat, dict) and type(stat.get("sample_frames")) is int and stat["sample_frames"] >= 20
        and _finite_number(stat.get("time_on_target_pct"))
    ]
    if tr.get("applicable") and len({s["time_on_target_pct"] for _, s in valid_sectors}) > 1:
        weakest = min(
            valid_sectors, key=lambda kv: kv[1].get("time_on_target_pct", 100.0)
        )
        strongest = max(
            valid_sectors, key=lambda kv: kv[1].get("time_on_target_pct", 0.0)
        )

        def _gain_text(stat: Dict[str, Any]) -> str:
            try:
                gain = float(stat.get("velocity_gain_mean"))
                lag = float(stat.get("lag_pct") or 0.0)
            except (TypeError, ValueError):
                return "—"
            return f"{gain:.2f}x" if gain > 0.0 or (gain == 0.0 and lag > 0.0) else "—"

        lines.append(
            f"- 跟枪八方向扇区：最弱 {weakest[0]}（在靶 {fmt_num(weakest[1].get('time_on_target_pct'))}% · "
            f"Gain {_gain_text(weakest[1])} · RMSE {fmt_num(weakest[1].get('rmse_deg'))}°） / "
            f"最强 {strongest[0]}（在靶 {fmt_num(strongest[1].get('time_on_target_pct'))}% · "
            f"Gain {_gain_text(strongest[1])}）"
        )

    grid = hm.get("tracking_density_grid") if isinstance(hm.get("tracking_density_grid"), dict) else {}
    cells = grid.get("cells") if isinstance(grid.get("cells"), list) else []
    if cells:
        grid_size = int(grid.get("grid_size") or 0)
        extent_r = float(grid.get("extent_r") or 0.0)
        if grid_size > 0 and len(cells) >= grid_size * grid_size and extent_r > 0.0:
            peak_idx = max(
                range(grid_size * grid_size), key=lambda i: int(cells[i] or 0)
            )
            row, col = divmod(peak_idx, grid_size)
            peak_u = (col + 0.5) / grid_size * 2.0 * extent_r - extent_r
            peak_v = extent_r - (row + 0.5) / grid_size * 2.0 * extent_r
            total_cells = sum(int(v or 0) for v in cells)
            share = (
                100.0 * float(cells[peak_idx] or 0) / total_cells if total_cells > 0 else 0.0
            )
            in_bounds = int(grid.get("in_bounds_samples") or 0)
            total_samples = int(grid.get("total_samples") or 0)
            lines.append(
                f"- 靶面停留密度（{grid_size}×{grid_size} 网格，±{extent_r:.1f}R）：峰值格 "
                f"(u≈{peak_u:+.2f}R, v≈{peak_v:+.2f}R) 占 {share:.1f}% · "
                f"在靶样本 {in_bounds}/{total_samples}"
            )

    if segs:
        seg_parts = [
            f"{s.get('window_sec')}s(准度{fmt_num(s.get('acc_pct'))}%/TTK {fmt_num(s.get('avg_ttk_ms'))}ms/LDLJ {fmt_num(s.get('ldlj'))})"
            for s in segs
        ]
        lines.append("- 局内分段表现走势：" + " → ".join(seg_parts))
    return lines


def _load_route3_telemetry_section_with_key(
    scenario: str, target_w0_ms: Optional[int], all_runs: Optional[List[Dict[str, Any]]] = None,
) -> Tuple[Optional[Dict[str, Any]], List[str], Optional[str]]:
    """只合并同名、起始时间接近且双向唯一的会话。歧义或缺失时不引用、不标记。"""
    key = (scenario or "").strip().lower()
    if not key or not target_w0_ms:
        return None, [], None

    match = None
    for fp, data in _iter_route3_reports(_route3_session_dirs()):
        meta = data.get("session_meta") or {}
        if (meta.get("scenario_name") or "").strip().lower() != key:
            continue
        start = _route3_ts_to_epoch_ms(meta.get("timestamp_utc"))
        if not start or abs(start - target_w0_ms) > RUN_MATCH_MS:
            continue
        coord = (data.get("accuracy_heatmap") or {}).get("coordinate_system")
        if meta.get("scenario_hash") in ROUTE3_SYNTHETIC_HASHES:
            continue
        if _route3_unverified_window(meta.get("integrity_check") or {}) or (coord != ROUTE3_BACKFILL_COORD and _route3_integrity_conflict(meta.get("integrity_check") or {})):
            continue
        if match is not None:
            return None, [], None
        if all_runs is not None:
            candidates = [r for r in all_runs if (r.get("scenario") or "").strip().lower() == key
                          and abs(r["window_start_epoch_ms"] - start) <= RUN_MATCH_MS]
            if len(candidates) != 1:
                return None, [], None
        match = fp, data
    if match is None:
        return None, [], None

    fp, data = match
    return data, _render_route3_telemetry_section(fp, data), _route3_session_key(fp, data)


def _load_route3_telemetry_section(
    scenario: str, target_w0_ms: Optional[int]
) -> Tuple[Optional[Dict[str, Any]], List[str]]:
    best_data, lines, _ = _load_route3_telemetry_section_with_key(scenario, target_w0_ms)
    return best_data, lines


def _deliver_brief(text: str, out: Optional[str], clip: bool) -> bool:
    """先完整交付至所有指定去处。失败时不推进任何复盘标记。"""
    try:
        if out:
            path = Path(out).resolve()
            if path.exists() and not path.is_file():
                raise OSError(f"输出目标不是普通文件：{out}")
            with ExitStack() as cleanup:
                # 显式输出路径输错时不代建父目录；写满或替换失败也保留旧简报。
                staged = _sibling_tmp(path, cleanup, create_parent=False)
                staged.write_text(text, encoding="utf-8")
                os.replace(staged, path)
            print(f"已写入 {out}")
        if clip:
            subprocess.run("clip", input=text.encode("utf-16-le" if os.name == "nt" else "utf-8"),
                           shell=False, check=True)
            print("已复制到剪贴板")
        if not out and not clip:
            print(text, flush=True)
    except (OSError, subprocess.SubprocessError, ValueError, RuntimeError) as exc:
        print(f"简报交付失败：{exc}", file=sys.stderr)
        return False
    return True


def cmd_exported_brief(
    scenario_filter: Optional[str] = None,
    last_n: Optional[int] = None,
    force: bool = False,
    no_mark: bool = False,
    compact: bool = False,
    out: Optional[str] = None,
    clip: bool = False,
) -> int:
    """专门针对 GUI「AI 教练」页面导出的 Route 3 JSON 生成复盘简报并回写已分析状态。"""
    exp_dir = os.path.join(BASE_DIR, "exported_sessions")
    if not os.path.isdir(exp_dir):
        print("暂无 exported_sessions/ 目录，请先在软件左侧「AI 教练」页面导出对局。")
        return 0

    state = read_coach_state()
    analyzed_set = {_ledger_key(key) for key in state.get("analyzed", {})}

    manifest_path = os.path.join(exp_dir, "manifest.json")
    manifest_allowed_files: Optional[set] = None
    manifest_keys: Dict[str, Optional[str]] = {}
    if os.path.isfile(manifest_path):
        mf = _strict_object(Path(manifest_path))
        if isinstance(mf, dict) and isinstance(mf.get("sessions"), list) and all(isinstance(item, dict) for item in mf["sessions"]):
            manifest_allowed_files = set()
            for item in mf["sessions"]:
                if isinstance(item, dict):
                    rel_file = item.get("exported_rel_path") or item.get("file")
                    if rel_file:
                        rel_norm = os.path.normpath(os.path.join(BASE_DIR, str(rel_file)))
                        norm = os.path.normcase(rel_norm)
                        manifest_allowed_files.add(norm)
                        key = item.get("session_key")
                        # 只以唯一明确的 manifest 映射提前跳过已分析文件。
                        manifest_keys[norm] = (_ledger_key(key) if isinstance(key, str) and key
                                               and norm not in manifest_keys else None)

    candidates: List[Tuple[int, str, str, Dict[str, Any]]] = []
    for fp in _report_paths(exp_dir):
        if os.path.basename(fp).lower() == "manifest.json" or fp.lower().endswith(".replay.json"):
            continue
        if manifest_allowed_files is not None and os.path.normcase(os.path.normpath(fp)) not in manifest_allowed_files:
            continue
        known = manifest_keys.get(os.path.normcase(os.path.normpath(fp)))
        if not force and known and (known in analyzed_set or os.path.basename(known) in analyzed_set):
            continue
        data = load_json(fp)
        if not _route3_report_shape(data):
            continue
        meta = data.get("session_meta") or {}
        hm = data.get("accuracy_heatmap") or {}
        ic = meta.get("integrity_check") or {}
        if meta.get("scenario_hash") in ROUTE3_SYNTHETIC_HASHES or _route3_unverified_window(ic):
            continue
        coord = str(hm.get("coordinate_system") or "")
        if coord != ROUTE3_BACKFILL_COORD and _route3_integrity_conflict(ic):
            continue
        scen = (meta.get("scenario_name") or "").strip()
        if scenario_filter and scenario_filter.lower() not in scen.lower():
            continue
        skey = _route3_session_key(fp, data)
        if not force and (skey in analyzed_set or os.path.basename(fp) in analyzed_set):
            continue
        ts = _route3_ts_to_epoch_ms(meta.get("timestamp_utc")) or int(os.path.getmtime(fp) * 1000)
        candidates.append((ts, skey, fp, data))

    candidates.sort(key=lambda x: x[0])
    if last_n:
        candidates = candidates[-last_n:]
    if not candidates:
        print("[提示] exported_sessions/ 中没有待分析的新导出对局（如需重看请加 --force）。")
        return 0

    briefs: List[str] = []
    done_keys: List[str] = []
    starts = []
    for _ts, skey, fp, d in candidates:
        meta = d.get("session_meta") or {}
        ic = meta.get("integrity_check") or {}
        os_sum = d.get("overall_summary") or {}
        scen = meta.get("scenario_name") or "Unknown"

        sec_lines = [
            f"# {scen} — 已导出 Route 3 遥测复盘简报",
            f"- session_key: `{skey}`  |  时间: `{meta.get('timestamp_utc', '')}`  |  时长: `{fmt_num(meta.get('duration_sec'))}s`",
            _route3_results_header(ic, os_sum),
            "",
        ]
        try:
            sec_lines.extend(_render_route3_telemetry_section(fp, d, compact=compact))
        except (TypeError, ValueError, OverflowError) as exc:
            print(f"跳过字段损坏的报告 {fp}：{exc}", file=sys.stderr)
            continue
        briefs.append("\n".join(sec_lines))
        done_keys.append(skey)
        ts = _route3_ts_to_epoch_ms(meta.get("timestamp_utc"))
        if ts and meta.get("scenario_name"):
            starts.append((meta["scenario_name"], ts))

    if not briefs:
        return 1
    if not _deliver_brief(("\n\n" + "=" * 72 + "\n\n").join(briefs), out, clip):
        return 1
    if not no_mark and done_keys:
        read_state()
        if starts:
            mark_analyzed_state(run_ts=max(ts for _, ts in starts), route3_starts=starts)
        # 最后消费本命令使用的导出清单：任一账本写失败，重试仍能选中此批。
        mark_coach_state_analyzed(done_keys, sync_runs=False)
        print(f"\n[状态已回写] 已将 {len(done_keys)} 局标记为「已分析」: {COACH_STATE_FILE}")
    return 0


# ---------------------------------------------------------------------------
# Extra utilities: --raw, --frames, --calibrate, --list, --status
# ---------------------------------------------------------------------------

def build_raw_section(bundle: Dict[str, Any]) -> List[str]:
    recs = bundle.get("records") or []
    entry = bundle["entry"]
    if not recs:
        return ["- 本局没有可读取的原始鼠标轨迹"]
    recs = km._collapse_same_ms(recs)
    ts = [r[0] for r in recs]
    dts = [b - a for a, b in zip(ts, ts[1:]) if b > a]
    dt_med = statistics.median(dts) if dts else 0.0
    pos = []
    x = y = 0
    for t, dx, dy, _btn in recs:
        x += dx
        y += dy
        pos.append((t, x, y))
    speeds = []
    dist = 0.0
    for i in range(1, len(pos)):
        dt = max(pos[i][0] - pos[i - 1][0], 1.0)
        d = ((pos[i][1] - pos[i - 1][1]) ** 2 + (pos[i][2] - pos[i - 1][2]) ** 2) ** 0.5
        dist += d
        speeds.append(d / dt * 1000.0)
    smooth = []
    for i in range(len(pos)):
        j = i
        while j + 1 < len(pos) and pos[j + 1][0] - pos[i][0] < 16.0:
            j += 1
        dt = pos[j][0] - pos[i][0]
        if dt >= 8.0:
            d = ((pos[j][1] - pos[i][1]) ** 2 + (pos[j][2] - pos[i][2]) ** 2) ** 0.5
            smooth.append(d / dt * 1000.0)
    lines = [
        f"- 来源 {entry['source']}（{len(recs)} 采样点，覆盖 {(ts[-1]-ts[0])/1000:.1f}s，中位间隔 {dt_med:.1f}ms ≈ {1000/dt_med:.0f}Hz）"
        if dt_med > 0 else f"- 来源 {entry['source']}（{len(recs)} 采样点）",
        f"- 原始路径总长 {dist:,.0f} counts；瞬时峰值 {max(speeds) if speeds else 0:,.0f} counts/s，16ms 平滑峰值 {max(smooth) if smooth else 0:,.0f} counts/s",
    ]
    return lines


def extract_frames_for_entry(
    entry: Dict[str, Any],
    times: List[float],
    ffmpeg: Optional[str] = None,
    outdir: str = "frames",
) -> Tuple[List[Tuple[float, str]], Optional[str]]:
    ff = find_ffmpeg(ffmpeg)
    if not ff:
        return [], "找不到 ffmpeg（可用 --ffmpeg 指定路径）"
    video = entry.get("video_path")
    if not video or not os.path.exists(video):
        return [], "本局未留存 MP4 录像（零视频极简模式下正常）"
    os.makedirs(outdir, exist_ok=True)
    tag = f"a{entry['ac_analysis_id']}" if entry.get("ac_analysis_id") else f"r{entry['seq_id']}"
    out = []
    for t in times:
        p = os.path.abspath(os.path.join(outdir, f"{tag}_{t:g}s.png"))
        r = subprocess.run(
            [ff, "-hide_banner", "-loglevel", "error", "-ss", f"{t:.3f}", "-i", video, "-frames:v", "1", "-y", p],
            capture_output=True,
        )
        if r.returncode == 0 and os.path.exists(p):
            out.append((t, p))
    return out, None


def cmd_calibrate(all_runs: List[Dict[str, Any]], analyses: Dict[int, Dict[str, Any]]) -> int:
    """Calibrate local kinematics.py against all Aiming Cookie native_flicking.v1 analyses."""
    flick_aids = [aid for aid, info in analyses.items() if info.get("analysis_type") == "flicking"]
    if not flick_aids:
        print("未找到 Aiming Cookie flicking 分析样本。")
        return 1

    by_aid = {r["ac_analysis_id"]: r for r in all_runs if r.get("ac_analysis_id")}
    eval_keys = [k for k, _n, _d in METRIC_META_FLICK] + ["path_length", "accel_duration_ms", "decel_duration_ms"]
    abs_errs: Dict[str, List[float]] = {k: [] for k in eval_keys}
    pct_errs: Dict[str, List[float]] = {k: [] for k in eval_keys}
    ac_vals: Dict[str, List[float]] = {k: [] for k in eval_keys}
    lo_vals: Dict[str, List[float]] = {k: [] for k in eval_keys}

    matched = 0
    for aid in flick_aids:
        ac_m = load_json(os.path.join(_ac_analysis_dir(aid), "metrics.json"), {}) or {}
        run_e = by_aid.get(aid)
        if not run_e or not ac_m:
            continue
        # Force AC raw trace for strict apples-to-apples calibration against AC runs
        ev = load_json(os.path.join(_ac_analysis_dir(aid), "evidence.json"), {}) or {}
        w0 = (ev.get("canonical_time_window") or {}).get("start_ms") or run_e["window_start_epoch_ms"]
        tp = run_e.get("trace_path")
        if not tp or not tp.endswith(".bin"):
            continue
        tr = pp.parse_acri_trace(tp, window_start_ms=w0)
        if not tr:
            continue
        res = km.analyze_flicking(tr["records"], None, None)
        matched += 1
        for k in eval_keys:
            av = (ac_m.get(k) or {}).get("value")
            lv = res["metrics"].get(k)
            if isinstance(av, (int, float)) and isinstance(lv, (int, float)):
                ac_vals[k].append(float(av))
                lo_vals[k].append(float(lv))
                abs_errs[k].append(abs(lv - av))
                if abs(av) > 1e-6:
                    pct_errs[k].append(abs(lv - av) / abs(av) * 100.0)

    print(f"=== 本地运动学引擎校准报告（对齐 {matched} 局 Aiming Cookie native_flicking.v1）===")
    print(f"{'指标':26s} | {'AC中位':>10s} | {'本地中位':>10s} | {'中位绝对差':>10s} | {'中位误差%':>9s}")
    print("-" * 78)
    for k in eval_keys:
        if not ac_vals[k]:
            continue
        acm = statistics.median(ac_vals[k])
        lom = statistics.median(lo_vals[k])
        mae = statistics.median(abs_errs[k])
        mpe = statistics.median(pct_errs[k]) if pct_errs[k] else 0.0
        print(f"{k:26s} | {acm:10.3f} | {lom:10.3f} | {mae:10.3f} | {mpe:8.2f}%")
    return 0


def cmd_list(runs: List[Dict[str, Any]], count: int, scenario_filter: Optional[str]) -> int:
    filtered = runs
    if scenario_filter:
        q = scenario_filter.lower()
        filtered = [r for r in runs if q in (r["scenario"] or "").lower()]
    tail = filtered[-count:]
    print(f"=== 对局记录（共 {len(filtered)} 局匹配，显示最近 {len(tail)} 局）===")
    print(f"{'序号':>6s} | {'时间':16s} | {'来源':9s} | {'题型':19s} | {'轨迹':2s} | {'场景':36s} | {'分数':>8s} | {'命中率':>6s}")
    print("-" * 116)
    for r in tail:
        f = r.get("facts") or {}
        h, mi = f.get("hits"), f.get("misses")
        acc_s = f"{h/(h+mi)*100:.1f}%" if (h is not None and mi is not None and (h + mi)) else "—"
        sc_s = (r["scenario"] or "")[:36]
        tr_s = "✓" if r.get("has_trace") else "·"
        print(f"#{r['seq_id']:<5d} | {r['completed_at_local']:16s} | {r['source']:9s} | {r['domain']:19s} | {tr_s:2s} | {sc_s:36s} | {fmt_num(f.get('score')):>8s} | {acc_s:>6s}")
    return 0


def cmd_status(runs: List[Dict[str, Any]], analyses: Dict[int, Dict[str, Any]]) -> int:
    import recorder  # 仅状态查询需要加载 Windows 原生输入模块。

    rec = recorder.get_recorder_status()
    st = read_state()
    last_ts = st.get("last_analyzed_ts")
    if last_ts is None and st.get("last_analyzed_id") in analyses:
        last_ts = analyses[st["last_analyzed_id"]].get("window_start_epoch_ms")

    from collections import Counter
    src_cnt = Counter(r["source"] for r in runs)
    dom_cnt = Counter(r["domain"] for r in runs)
    traced_cnt = sum(1 for r in runs if r.get("has_trace"))

    print("=== AI Coach 综合状态 ===")
    print(f"后台录制器: {'✅ 运行中 (PID=' + str(rec['pid']) + ')' if rec['running'] else '❌ 未运行'} | 开机自启: {'✅ 已安装' if rec['autostart'] else '❌ 未安装'} | KovaaK's: {'🎮 运行中' if rec['kovaak_running'] else '⏸️ 未启动'}")
    print(f"极简存档占用: {rec['native_count']} 局，共 {rec['native_mb']:.2f} MB（无录像）")
    print(f"全源统一对局: {len(runs)} 局（有原始轨迹 {traced_cnt} 局）")
    print(f"  来源分布: {dict(src_cnt)}")
    print(f"  题型分布: {dict(dom_cnt)}")
    if runs:
        latest = runs[-1]
        print(f"最新对局: #{latest['seq_id']} [{latest['domain']}] {latest['scenario']} ({latest['completed_at_local']} · {latest['source']})")
        if last_ts is not None:
            new_runs = pending_runs(runs, st, last_ts)
            new_traced = [r for r in new_runs if r.get("has_trace")]
            print(f"上次已复盘时间戳: {sources.format_epoch_local(last_ts)} ({st.get('last_analyzed_key') or 'AC#' + str(st.get('last_analyzed_id'))})")
            if new_runs:
                print(f"🔔 发现新对局！共 {len(new_runs)} 局未分析（其中 {len(new_traced)} 局带鼠标轨迹）。")
        else:
            new_runs = []
            print("尚未记录已复盘状态。")

        unmarked_exported: List[str] = []
        split_r3: List[str] = []
        coach_check_err: Optional[str] = None
        try:
            coach_state = read_coach_state()
            analyzed_keys = {_ledger_key(key) for key in coach_state.get("analyzed", {})}
            unmarked_exported = _collect_unmarked_exported_keys(analyzed_keys=analyzed_keys)
            history_keys = set(st.get("history_keys", []))
            reviewed_runs = [r for r in runs if r.get("run_key") in history_keys]
            unmarked_exported_lk = {_ledger_key(k) for k in unmarked_exported}
            split_r3 = [
                k for k in _find_unmarked_route3_keys_for_runs(reviewed_runs, runs, analyzed_keys=analyzed_keys)
                if _ledger_key(k) not in unmarked_exported_lk
            ]
        except ValueError as exc:
            coach_check_err = str(exc)

        if coach_check_err:
            print(f"⚠️ GUI/Route 3 账本 (state/coach_state.json) 检查失败: {coach_check_err}")
        if unmarked_exported:
            samples = ", ".join(unmarked_exported[-5:])
            print(f"⚠️ GUI/Route 3 账本 (state/coach_state.json): exported_sessions/ 仍有 {len(unmarked_exported)} 局未标记「已分析」（最新示例: {samples}）")
        if split_r3:
            samples = ", ".join(split_r3[-5:])
            print(f"⚠️ 账本不一致: {len(split_r3)} 局已在 .state.json 标记复盘，但未写入 state/coach_state.json（软件界面不会显示「已分析」；最新: {samples}）")

        if last_ts is not None and not new_runs:
            if not coach_check_err and not unmarked_exported and not split_r3:
                print("✅ 当前没有待复盘的对局（双账本一致）。")
            else:
                print("ℹ️ 全源账本 (.state.json) 无待复盘，但 state/coach_state.json 仍有未标记的 Route 3 对局或检查告警（见上方提示）。")
    return 0


def _scenario_key_metrics_summary(domain: str, traced_runs: List[Dict[str, Any]]) -> str:
    """Format 2-3 domain-specific median kinematic metrics across traced_runs."""
    if not traced_runs:
        return "（无轨迹数据）"
    rows: Dict[str, List[float]] = {}
    for r in traced_runs:
        for k, v in (r.get("metrics") or {}).items():
            if isinstance(v, (int, float)):
                rows.setdefault(k, []).append(float(v))
    med = lambda k: statistics.median(rows[k]) if rows.get(k) else None

    if domain == "flicking":
        d, rv, pe = med("decel_frac"), med("reverse_ratio"), med("path_efficiency")
        return f"减速 {fmt_num(d)} / 修正 {fmt_num(rv)} / 效率 {fmt_num(pe)}"
    if domain == "dynamic_clicking":
        d, rv, cm = med("decel_frac"), med("reverse_ratio"), med("click_on_move_ratio")
        return f"减速 {fmt_num(d)} / 修正 {fmt_num(rv)} / 行进开火 {fmt_num(cm)}"
    if domain == "target_switching":
        sw, tt, ov = med("switch_duration_ms"), med("hold_ttk_ms"), med("overshot_ratio")
        return f"转火 {fmt_num(sw)}ms / 单杀 {fmt_num(tt)}ms / 过射 {fmt_num(ov)}"
    sp, cv, dw = med("mean_speed"), med("speed_cv"), med("turnaround_dwell_ms")
    return f"均速 {fmt_num(sp)} / 波动CV {fmt_num(cv)} / 停滞 {fmt_num(dw)}ms"


def _build_route3_profile_block(runs: List[Dict[str, Any]]) -> str:
    """聚合 Route 3 实机 3D 遥测会话为长期选手生物力学画像区块（AUTO-ROUTE3 标记）。

    任务包 D 契约：
    - 仅聚合具备有效 3D 落点的会话（排除 RawInput 回填、零射击与合成标记）；
    - 仅保留玩家真实对局历史中出现过的场景，避免合成演示数据污染长期画像；
    - 每场景取最近 ≤20 局有效会话的中位数，分“落点分布”与“甩枪力学/平滑度”两表。
    """
    sessions = _collect_route3_sessions()
    valid = [(ts, d) for ts, d in sessions if _route3_is_valid_3d(d)]
    backfilled = sum(
        1 for _ts, d in sessions
        if ((d.get("accuracy_heatmap") or {}).get("coordinate_system") or "") == ROUTE3_BACKFILL_COORD
    )

    known = {(r.get("scenario") or "").strip().lower() for r in runs if r.get("scenario")}
    grouped: Dict[str, List[Tuple[int, Dict[str, Any]]]] = {}
    for ts, d in valid:
        name = ((d.get("session_meta") or {}).get("scenario_name") or "").strip()
        if not name:
            continue
        if known and name.lower() not in known:
            continue
        grouped.setdefault(name, []).append((ts, d))

    lines = [
        "<!-- AUTO-ROUTE3:START -->",
        "",
        "## Route 3 3D 靶面生物力学画像（内存遥测自动聚合）",
        "",
        f"_有效 3D 会话共 {len(valid)} 局（另排除 RawInput 回填 {backfilled} 局与零射击/合成标记）；"
        "下表按场景取最近 ≤20 局有效会话中位数，落点坐标为归一化半径 R=1.0_",
        "",
    ]
    if not grouped:
        lines.append("- 暂无可聚合的有效 3D 遥测会话（需 kovaaks-telemetry 实机对局导出；回填会话不计入）。")
        lines.append("<!-- AUTO-ROUTE3:END -->")
        return "\n".join(lines)

    def med(vals: List[Any]) -> Optional[float]:
        nums = [float(v) for v in vals if _finite_number(v)]
        return statistics.median(nums) if nums else None

    ordered = sorted(grouped.items(), key=lambda kv: -kv[1][-1][0])[:8]
    quad_cn = {"top_right": "右上", "top_left": "左上", "bottom_left": "左下", "bottom_right": "右下"}

    lines.extend([
        "### 靶面落点分布（分象限偏差与径向占比）",
        "",
        "| 场景 | 有效3D局数 | 命中质心(u,v) | 脱靶质心(u,v) | 靶心% | 内环% | 边缘% | 近距脱靶% | 远距脱靶% | 主导象限 |",
        "|---|---|---|---|---|---|---|---|---|---|",
    ])
    for name, lst in ordered:
        recent = lst[-20:]
        hms = [(d.get("accuracy_heatmap") or {}) for _ts, d in recent]
        hu = med([(h.get("hit_centroid") or {}).get("u") for h in hms])
        hv = med([(h.get("hit_centroid") or {}).get("v") for h in hms])
        mu = med([(h.get("miss_centroid") or {}).get("u") for h in hms])
        mv = med([(h.get("miss_centroid") or {}).get("v") for h in hms])
        rz = [(h.get("radial_zone_pct") or {}) for h in hms]
        bull = med([r.get("bullseye_0_to_0.33") for r in rz])
        inner = med([r.get("inner_ring_0.33_to_0.66") for r in rz])
        edge = med([r.get("outer_edge_0.66_to_1.0") for r in rz])
        near = med([r.get("near_miss_1.0_to_1.5") for r in rz])
        far = med([r.get("far_miss_gt_1.5") for r in rz])
        qd = [(h.get("quadrant_distribution_pct") or {}) for h in hms]
        qmed = {k: med([q.get(k) for q in qd]) for k in quad_cn}
        dom = max(qmed, key=lambda k: qmed[k] if qmed[k] is not None else -1.0)
        dom_s = f"{quad_cn[dom]} {fmt_num(qmed[dom])}%" if qmed[dom] is not None else "—"
        lines.append(
            f"| {name} | {len(recent)} | ({fmt_num(hu)}, {fmt_num(hv)}) | ({fmt_num(mu)}, {fmt_num(mv)}) | "
            f"{fmt_num(bull)} | {fmt_num(inner)} | {fmt_num(edge)} | {fmt_num(near)} | {fmt_num(far)} | {dom_s} |"
        )

    non_tracking_ordered: List[Tuple[str, List[Tuple[int, Dict[str, Any]]]]] = []
    tracking_ordered: List[Tuple[str, List[Tuple[int, Dict[str, Any]]]]] = []
    for name, lst in ordered:
        recent = lst[-20:]
        trk_cnt = sum(1 for _ts, d in recent if _route3_is_continuous_tracking(d))
        if trk_cnt * 2 >= len(recent):
            tracking_ordered.append((name, lst))
        else:
            non_tracking_ordered.append((name, lst))

    if non_tracking_ordered:
        lines.extend([
            "",
            "### 甩枪着陆力学与平滑度（过冲/微调/LDLJ/震颤/点击牵拉）",
            "",
            "| 场景 | 一步到位% | 过冲率% | 不足率% | 平均微调ms | LDLJ中位 | 8-25Hz震颤比 | 点击牵拉 |",
            "|---|---|---|---|---|---|---|---|",
        ])
        for name, lst in non_tracking_ordered:
            recent = lst[-20:]
            # 跳过解算层已抑制逐发甩枪的光束会话（如 E 版 StaticSwitchingVox），避免全 0 稀释历史着陆中位数
            fks = [
                (d.get("flick_kinetics") or {})
                for _ts, d in recent
                if not _route3_is_beam_like(d)
            ]
            sms = [(d.get("smoothness_and_mechanics") or {}) for _ts, d in recent]
            lc = [(f.get("initial_landing_classification_pct") or {}) for f in fks]
            on = med([x.get("on_target_initial") for x in lc])
            over = med([x.get("overshoot") for x in lc])
            under = med([x.get("undershoot") for x in lc])
            micro = med([f.get("avg_micro_correction_duration_ms") for f in fks])
            ldlj = med([s.get("log_dimensionless_jerk_avg") for s in sms])
            tremor = med([s.get("high_freq_tremor_8_25hz_power_ratio") for s in sms])
            # 「点击牵拉」列：只聚合非跟靶（单发点击）会话，格式 `0.056R (SE)`；
            # 方向取出现频次最高的主导方向，用于判断牵拉底噪是否长期朝同一侧。
            cds = [
                ((d.get("smoothness_and_mechanics") or {}).get("click_disturbance") or {})
                for _ts, d in recent
                if not _route3_is_beam_like(d)
            ]
            drift_med = med([c.get("avg_pre_click_12ms_drift_norm") for c in cds])
            dir_cnt: Dict[str, int] = {}
            for c in cds:
                pd = c.get("dominant_pull_direction")
                if pd and pd != "none":
                    dir_cnt[pd] = dir_cnt.get(pd, 0) + 1
            if drift_med is None:
                pull_cell = "—"
            else:
                dom_dir = max(dir_cnt, key=lambda k: dir_cnt[k]) if dir_cnt else "none"
                pull_cell = f"{fmt_num(drift_med)}R ({dom_dir})"
            lines.append(
                f"| {name} | {fmt_num(on)} | {fmt_num(over)} | {fmt_num(under)} | {fmt_num(micro)} | {fmt_num(ldlj)} | {fmt_num(tremor)} | {pull_cell} |"
            )

    if tracking_ordered:
        lines.extend([
            "",
            "### 跟靶 3D 同步动力学与平滑度（增益/折返延迟/RMSE/在靶率/LDLJ/震颤/四分位）",
            "",
            "| 场景 | 有效3D局数 | 速度增益Gain | 折返延迟ms | 稳态RMSE° | 在靶率% | LDLJ中位 | 8-25Hz震颤比 | 增益四分位距 |",
            "|---|---|---|---|---|---|---|---|---|",
        ])
        for name, lst in tracking_ordered:
            recent = lst[-20:]
            trs = [d["tracking_analysis"] for _ts, d in recent if (d.get("tracking_analysis") or {}).get("applicable")]
            sms = [(d.get("smoothness_and_mechanics") or {}) for _ts, d in recent]
            gain = med([_tracking_gain(t) for t in trs])
            rev_lat = med([_reversal_latency(t) for t in trs])
            rmse = med([t.get("steady_state_rmse_deg") for t in trs])
            tot = med([t.get("time_on_target_pct") for t in trs])
            ldlj = med([s.get("log_dimensionless_jerk_avg") for s in sms])
            tremor = med([s.get("high_freq_tremor_8_25hz_power_ratio") for s in sms])
            # 「增益四分位距」列：区分“全程匀速同步”与“掉速+过冲正负抵消的伪稳定”，
            # 格式 `0.43 (0.60~1.03)`，括号内为跨局 p25 / p75 中位。
            quads = [_route3_gain_quartiles(t) for t in trs if t.get("applicable")]
            p25_med = med([q[0] for q in quads if q[0] is not None])
            p75_med = med([q[1] for q in quads if q[1] is not None])
            iqr_med = med([q[2] for q in quads if q[2] is not None])
            if iqr_med is None or p25_med is None or p75_med is None:
                iqr_cell = "—"
            else:
                iqr_cell = f"{fmt_num(iqr_med)} ({fmt_num(p25_med)}~{fmt_num(p75_med)})"
            lines.append(
                f"| {name} | {len(recent)} | {fmt_num(gain)} | {fmt_num(rev_lat)} | {fmt_num(rmse)} | {fmt_num(tot)} | {fmt_num(ldlj)} | {fmt_num(tremor)} | {iqr_cell} |"
            )
    lines.append("<!-- AUTO-ROUTE3:END -->")
    return "\n".join(lines)


def _replace_memory_block(existing: str, start: str, end: str, block: str) -> str:
    """保留区块外全部字符；异常、重复标记拒写，和 Rust 硬件区块共锁。"""
    if start not in existing and end not in existing:
        return existing + "\n\n" + block + "\n"
    if existing.count(start) != 1 or existing.count(end) != 1 or existing.index(start) >= existing.index(end):
        raise ValueError("自动档案区块标记异常，原文件未改动")
    return existing[:existing.index(start)] + block + existing[existing.index(end) + len(end):]


def cmd_sync_memory(runs: List[Dict[str, Any]], cache: sources.CacheIndex) -> int:
    """Refresh auto-generated baselines & device specs in memory/player_profile.md."""
    mem_dir = os.path.join(BASE_DIR, "memory")
    os.makedirs(mem_dir, exist_ok=True)
    profile_path = os.path.join(mem_dir, "player_profile.md")

    latest_cfg: Dict[str, Any] = {}
    for r in reversed(runs):
        if r.get("summary"):
            latest_cfg = r["summary"]
            break

    cal = load_json(os.path.join(ROOT, "config", "calibration.json"), {}) or {}
    cm360 = cal.get("cm_per_360")

    # Select top active scenarios: >=3 traced runs in recent 300 runs + top per domain, max 12
    by_sc: Dict[str, List[Dict[str, Any]]] = {}
    for r in runs:
        sc = r.get("scenario")
        if sc:
            by_sc.setdefault(sc, []).append(r)

    recent_traced_cnt: Dict[str, int] = {}
    for r in runs[-300:]:
        if r.get("has_trace"):
            recent_traced_cnt[r["scenario"]] = recent_traced_cnt.get(r["scenario"], 0) + 1

    picked: List[str] = [sc for sc, cnt in sorted(recent_traced_cnt.items(), key=lambda x: -x[1]) if cnt >= 3]
    for dom in ("flicking", "dynamic_clicking", "target_switching", "continuous_tracking"):
        dom_cands = [
            (sc, len(lst))
            for sc, lst in by_sc.items()
            if lst[-1].get("domain") == dom and any(x.get("has_trace") for x in lst)
        ]
        dom_cands.sort(key=lambda x: -x[1])
        for sc, _cnt in dom_cands[:2]:
            if sc not in picked:
                picked.append(sc)
    picked = picked[:12]

    lines = [
        "<!-- AUTO-BASELINES:START -->",
        f"_最后同步：{datetime.now(CST).strftime('%Y-%m-%d %H:%M')} | 累计全源对局：{len(runs)} 局（含轨迹 {sum(1 for r in runs if r.get('has_trace'))} 局）_",
        "",
        "## 设备与灵敏度配置",
        "",
    ]
    cfg_parts = [
        f"{k}={latest_cfg[k]}"
        for k in ("Sens Scale", "Horiz Sens", "Vert Sens", "DPI", "FOV", "FOVScale", "Resolution")
        if latest_cfg.get(k)
    ]
    if isinstance(cm360, (int, float)):
        cfg_parts.append(f"cm/360≈{cm360:.2f}")
    lines.append("- " + " · ".join(cfg_parts) if cfg_parts else "- 暂无设备配置")
    lines.extend([
        "",
        "## 主力场景 20 局动态基线（按 4 题型自动统计）",
        "",
        "| 场景 | 题型 | 总/轨迹局 | 最高分(PB) | 近20局中位分 | 近20局中位准度 | 关键运动学基线 |",
        "|---|---|---|---|---|---|---|",
    ])

    for sc in picked:
        lst = by_sc[sc]
        dom = lst[-1]["domain"]
        traced_lst = [r for r in lst if r.get("has_trace")]
        recent20 = lst[-20:]
        recent20_traced = traced_lst[-20:]
        sources.ensure_baseline_metrics(recent20_traced, cache)

        scores = [r["facts"]["score"] for r in lst if isinstance((r.get("facts") or {}).get("score"), (int, float))]
        pb = max(scores) if scores else None
        r20_scores = [r["facts"]["score"] for r in recent20 if isinstance((r.get("facts") or {}).get("score"), (int, float))]
        med_score = statistics.median(r20_scores) if r20_scores else None
        r20_accs = []
        for r in recent20:
            f = r.get("facts") or {}
            h, mi = f.get("hits"), f.get("misses")
            if h is not None and mi is not None and (h + mi) > 0:
                r20_accs.append(h / (h + mi) * 100.0)
        med_acc = statistics.median(r20_accs) if r20_accs else None
        km_str = _scenario_key_metrics_summary(dom, recent20_traced)
        lines.append(
            f"| {sc} | {DOMAIN_CN.get(dom, dom)} | {len(lst)}/{len(traced_lst)} | "
            f"{fmt_num(pb)} | {fmt_num(med_score)} | {f'{med_acc:.1f}%' if med_acc is not None else '—'} | {km_str} |"
        )
    lines.append("<!-- AUTO-BASELINES:END -->")
    auto_block = "\n".join(lines)

    route3_block = _build_route3_profile_block(runs)
    path = Path(profile_path)
    with _coach_state_write_lock(path), ExitStack() as cleanup:
        try:
            existing = path.read_bytes().decode("utf-8")
        except FileNotFoundError:
            existing = "# 玩家档案与长期基线（跨对话记忆）\n"
        updated = _replace_memory_block(existing, "<!-- AUTO-BASELINES:START -->",
                                        "<!-- AUTO-BASELINES:END -->", auto_block)
        updated = _replace_memory_block(updated, "<!-- AUTO-ROUTE3:START -->",
                                        "<!-- AUTO-ROUTE3:END -->", route3_block)
        # 手动编辑者不一定遵守锁；写入前再比对原字节。
        if path.exists() and path.read_bytes().decode("utf-8") != existing:
            raise ValueError("玩家档案在同步期间变化，请重试，原文件未改动")
        pending = _sibling_tmp(path, cleanup)
        pending.write_bytes(updated.encode("utf-8"))
        os.replace(pending, path)
    print(f"已刷新玩家基线记忆: {profile_path}（覆盖 {len(picked)} 个主力场景，含 Route 3 3D 生物力学画像）")
    return 0


def _parse_cli() -> Tuple[argparse.ArgumentParser, argparse.Namespace]:
    ap = argparse.ArgumentParser(description="生成 AI Coach 4 题型本地教练简报")
    ap.add_argument("--last", type=int, help="最近 N 局（每局一份简报）")
    ap.add_argument("--analysis", type=int, help="指定 Aiming Cookie 分析 id")
    ap.add_argument("--run", type=int, help="指定统一对局序号 seq_id")
    ap.add_argument("--scenario", help="按场景名子串筛选（不区分大小写）")
    ap.add_argument("--new", action="store_true", help="仅分析尚未复盘的新对局（按 .state.json 记录）")
    ap.add_argument("--force", action="store_true", help="强制重新分析（配合 --new 使用）")
    ap.add_argument("--status", action="store_true", help="查看录制器与未分析状态")
    ap.add_argument("--list", nargs="?", const=15, type=int, metavar="N", help="列出最近 N 局跨源对局")
    playlist_cmd = ap.add_mutually_exclusive_group()
    playlist_cmd.add_argument("--list-scenarios", nargs="?", const="", default=None, metavar="关键词",
                              help="列出前 50 个本机场景的游玩局数与物理签名")
    playlist_cmd.add_argument("--write-playlist", metavar="练习清单名", help="写入 KovaaK's 练习清单并同步更新练习进度账本")
    ap.add_argument("--archetype", choices=list(sce_parser.PHYSICS_ARCHETYPES), help="按本机场景的物理机制筛选")
    ap.add_argument("--focus", help="本轮训练重点")
    ap.add_argument("--item", action="append", metavar="场景名|目标局数|目标指标阈值|大白话动作口诀",
                    help="每项练习传入一次，共 1 至 8 项")
    ap.add_argument("--calibrate", action="store_true", help="用 Aiming Cookie 样本校准本地计算口径")
    ap.add_argument("--sync-memory", action="store_true", help="刷新 memory/player_profile.md 跨对话基线记忆")
    ap.add_argument("--local-only", action="store_true", help="强制使用本地运动学引擎重算（不读 AC 派生表）")
    ap.add_argument("--compact", action="store_true", help="导出局普通摘要不展开回放，不改变已有导出档位")
    ap.add_argument("--mark-run-keys", nargs="+", metavar="KEY", help="复盘后按稳定全源run_key回写，不重复生成简报")
    ap.add_argument("--no-mark", action="store_true", help="不更新 .state.json / coach_state.json 已分析状态")
    ap.add_argument("--exported", action="store_true", help="读取 exported_sessions/ 中尚未分析的导出对局并生成 Route 3 简报")
    ap.add_argument("--sens-audit", action="store_true", help="按物理 cm/360° 分档生成纯客观灵敏度生物力学对照表（供 AI 独立裁决）")
    ap.add_argument("--mark-analyzed", nargs="+", metavar="KEY", help="手动将指定 session_key 标记为已分析并回写 state/coach_state.json")
    ap.add_argument("--mark-all-exported", action="store_true", help="将 exported_sessions/ 中所有已导出对局批量标记为已分析")
    ap.add_argument("--mark-all-sessions", action="store_true", help="将 exported_sessions/ 与 ../sessions/ 中的全部 Route 3 对局批量标记为已分析（适用于全量复盘后）")
    ap.add_argument("--summary", default="", help="配合 --mark-analyzed / --mark-all-* 使用的一句话复盘摘要")
    ap.add_argument("--trend", type=int, default=6, help="走势表显示局数，默认 6")
    ap.add_argument("--out", help="写入文件")
    ap.add_argument("--clip", action="store_true", help="复制到剪贴板")
    ap.add_argument("--replay-tier", choices=["L1", "L2", "L3", "auto", "l1", "l2", "l3", "AUTO"], default=None, help="Route 3 回放信息档位：默认自动跟随导出档位（无标注历史局按 L2）；也可强制指定 L1 / L2 / L3")
    ap.add_argument("--raw", action="store_true", help="追加原始输入采样校验")
    ap.add_argument("--frames", help="按时间锚点抽帧（仅存在 MP4 时可用），如 13.3,28.8")
    ap.add_argument("--ffmpeg", help="ffmpeg 路径（默认自动找）")
    args = ap.parse_args()
    if args.compact and not args.exported:
        ap.error("--compact 仅配合 --exported")
    if args.archetype and args.list_scenarios is None:
        ap.error("--archetype 需要与 --list-scenarios 一起使用")
    if args.write_playlist is None and (args.item is not None or args.focus is not None):
        ap.error("--focus 与 --item 需要与 --write-playlist 一起使用")
    return ap, args


def _dispatch_workspace_command(ap: argparse.ArgumentParser, args: argparse.Namespace) -> Optional[int]:
    if args.list_scenarios is not None:
        rows = local_scenario_catalog(args.list_scenarios, args.archetype or "")
        print("| 场景精确名称 (Scenario Name) | 历史局数 | 物理机制分类 | .sce 物理特征签名 (Physics Signature) |")
        print("|---|---|---|---|")
        for row in rows:
            cells = [str(row[k]).replace("|", r"\|") for k in ("scenario_name", "played_runs", "archetype", "physics_tag")]
            print("| " + " | ".join(cells) + " |")
        return 0
    if args.write_playlist is not None:
        items = []
        try:
            for item in args.item or []:
                fields = item.split("|", 3)
                if len(fields) != 4:
                    raise ValueError("--item 格式应为 场景名|目标局数|目标指标阈值|大白话动作口诀")
                name, runs, goal, cue = fields
                items.append({"scenario_name": name, "target_runs": int(runs),
                              "target_metric_goal": goal, "action_cue": cue})
            receipt = write_kovaaks_playlist_and_prescription(args.write_playlist, args.focus, items)
        except (ValueError, OSError) as exc:
            ap.error(str(exc))
        print(f"已写入 {receipt['scenario_count']} 项练习")
        for path in receipt["playlist_file_paths"]:
            print(path)
        print(receipt["state_path"])
        return 0
    req_tier = (args.replay_tier or "").strip().upper()
    if req_tier in ("L1", "L2", "L3"):
        os.environ["KOVAAKS_REPLAY_TIER_EXPLICIT"] = req_tier
    else:
        os.environ.pop("KOVAAKS_REPLAY_TIER_EXPLICIT", None)

    if args.mark_analyzed and not args.mark_run_keys:
        newly, total = mark_coach_state_analyzed(args.mark_analyzed, summary=args.summary)
        print(f"已回写 {len(args.mark_analyzed)} 局（本次新增 {newly} 局，累计已分析 {total} 局） -> {COACH_STATE_FILE}")
        return 0

    if args.mark_all_exported:
        keys = collect_route3_keys_in_dir(os.path.join(BASE_DIR, "exported_sessions"))
        newly, total = mark_coach_state_analyzed(keys, summary=args.summary)
        print(f"已扫描 exported_sessions/ 共 {len(keys)} 局（本次新增 {newly} 局，累计已分析 {total} 局） -> {COACH_STATE_FILE}")
        return 0

    if args.mark_all_sessions:
        seen_k = set()
        all_keys: List[str] = []
        for d in [os.path.join(BASE_DIR, "exported_sessions"), os.path.join(os.path.dirname(BASE_DIR), "sessions")]:
            for k in collect_route3_keys_in_dir(d):
                if k not in seen_k:
                    seen_k.add(k)
                    all_keys.append(k)
        newly, total = mark_coach_state_analyzed(all_keys, summary=args.summary)
        print(f"已扫描全部 Route 3 会话共 {len(all_keys)} 局（本次新增 {newly} 局，累计已分析 {total} 局） -> {COACH_STATE_FILE}")
        return 0

    if args.exported:
        return cmd_exported_brief(
            scenario_filter=args.scenario,
            last_n=args.last,
            force=args.force,
            no_mark=args.no_mark,
            compact=args.compact,
            out=args.out, clip=args.clip,
        )

    if args.sens_audit:
        sens_md = _build_sensitivity_bucket_comparison_markdown(
            _collect_route3_sessions(),
            scenario_filter=args.scenario,
        )
        return 0 if _deliver_brief(sens_md, args.out, args.clip) else 1

    return None


def main() -> int:
    try:
        sys.stdout.reconfigure(encoding="utf-8")
    except (AttributeError, OSError, ValueError):
        pass
    ap, args = _parse_cli()
    handled = _dispatch_workspace_command(ap, args)
    if handled is not None:
        return handled

    cache = sources.CacheIndex()
    analyses = sources.index_ac_analyses(cache=cache)
    runs = sources.discover_unified_runs(cache=cache)

    try:
        if args.mark_run_keys:
            wanted = set(args.mark_run_keys)
            matches = [r for r in runs if r["run_key"] in wanted]
            if len(matches) != len(wanted) or {r["run_key"] for r in matches} != wanted:
                raise ValueError("全源 run_key 缺失或歧义，未改动状态")
            if args.mark_analyzed:
                newly, total = mark_coach_state_analyzed(args.mark_analyzed, summary=args.summary)
                print(f"已回写 {len(args.mark_analyzed)} 局（本次新增 {newly} 局，累计已分析 {total} 局） -> {COACH_STATE_FILE}")
            mark_analyzed_state(run_keys=[r["run_key"] for r in matches],
                                run_ts=max(r["window_start_epoch_ms"] for r in matches),
                                ac_ids=[r["ac_analysis_id"] for r in matches if r.get("ac_analysis_id")] or None)
            unmarked_r3 = _find_unmarked_route3_keys_for_runs(matches, runs)
            if not unmarked_r3:
                print(f"全源复盘状态已回写 {len(matches)} 局（匹配的 Route 3 均已在 state/coach_state.json 标记，或无匹配 Route 3 遥测）。")
            else:
                print(f"全源复盘状态已回写 {len(matches)} 局。")
                print("⚠️ 注意：软件界面「已分析」只认 state/coach_state.json；以下匹配的 Route 3 局尚未标记：")
                for skey in unmarked_r3:
                    print(f"  - {skey}")
                quoted = " ".join(f'"{k}"' for k in unmarked_r3)
                print(f'若本次确实分析了上述 Route 3 报告，请执行: py ac_brief.py --mark-analyzed {quoted} --summary "一句结论"')
            return 0
        if args.calibrate:
            return cmd_calibrate(runs, analyses)
        if args.sync_memory:
            return cmd_sync_memory(runs, cache)
        if args.status:
            return cmd_status(runs, analyses)
        if args.list is not None:
            return cmd_list(runs, args.list, args.scenario)

        # Explicit Aiming Cookie analysis id mode
        if args.analysis is not None:
            aid = args.analysis
            if aid not in analyses:
                sys.exit(f"找不到已完成的 Aiming Cookie 分析 #{aid}")
            raw_m = load_json(os.path.join(_ac_analysis_dir(aid), "metrics.json"), {}) or {}
            use_legacy = bool(raw_m) and (not args.local_only)
            matched_run = next((r for r in runs if r.get("ac_analysis_id") == aid), None)

            if use_legacy:
                text = build_ac_legacy_brief(aid, analyses, trend_n=args.trend)
                bundle = sources.load_full_run(matched_run, cache=cache) if (matched_run and args.raw) else None
            else:
                if not matched_run:
                    sys.exit(f"未找到 analysis:{aid} 对应的原始轨迹记录。")
                text = build_unified_brief(matched_run, runs, cache, analyses, trend_n=args.trend)
                bundle = sources.load_full_run(matched_run, cache=cache) if args.raw else None

            extra = []
            if args.raw and bundle:
                extra.extend(["## 8. 原始输入（L0 层采样）", ""] + build_raw_section(bundle) + [""])
            if args.frames and matched_run:
                times = [float(x) for x in args.frames.split(",") if x.strip()]
                got, err = extract_frames_for_entry(matched_run, times, ffmpeg=args.ffmpeg)
                extra.extend(["## 9. 录像抽帧（本地 MP4，L0 层）", ""])
                extra.extend([f"- 抽帧失败：{err}"] if err else [f"- {t:.1f}s → {p}" for t, p in got])
                extra.append("")
            if extra:
                text += "\n\n" + "\n".join(extra)

        else:
            # Unified runs mode (--run, --scenario, --new, --last)
            pool = runs
            if args.scenario:
                q = args.scenario.lower()
                pool = [r for r in runs if q in (r["scenario"] or "").lower()]
            if not pool:
                sys.exit(f"没有匹配的对局记录（scenario={args.scenario}）。")

            if args.run is not None:
                targets = [r for r in runs if r["seq_id"] == args.run]
                if not targets:
                    sys.exit(f"找不到序号 #{args.run} 的对局。")
            elif args.new:
                st = read_state()
                last_ts = st.get("last_analyzed_ts")
                if last_ts is None and st.get("last_analyzed_id") in analyses:
                    last_ts = analyses[st["last_analyzed_id"]].get("window_start_epoch_ms")
                if last_ts is not None and not args.force:
                    new_pool = pending_runs(pool, st, last_ts)
                    if not new_pool:
                        print("[提示] 没有新的已完成对局需要分析。")
                        print(f"- 上次已分析时间: {sources.format_epoch_local(last_ts)}")
                        print(f"- 最新记录对局: #{pool[-1]['seq_id']} {pool[-1]['scenario']} ({pool[-1]['completed_at_local']})")
                        print("- 如果刚在 KovaaK's 打完新局，请稍等 1 秒让后台录制器写入；如需重新复盘请加 --force。")
                        return 0
                    traced_new = [r for r in new_pool if r.get("has_trace")]
                    cand = traced_new if traced_new else new_pool
                    targets = cand[-(args.last or 1) :]
                else:
                    traced = [r for r in pool if r.get("has_trace")]
                    cand = traced if traced else pool
                    targets = cand[-(args.last or 1) :]
            elif args.last:
                targets = pool[-args.last :]
            else:
                traced = [r for r in pool if r.get("has_trace")]
                targets = [traced[-1]] if traced else [pool[-1]]

            briefs = []
            for r in targets:
                b_txt = build_unified_brief(r, runs, cache, analyses, trend_n=args.trend)
                extra = []
                if args.raw:
                    bundle = sources.load_full_run(r, cache=cache)
                    extra.extend(["## 8. 原始输入（L0 层采样）", ""] + build_raw_section(bundle) + [""])
                if args.frames:
                    times = [float(x) for x in args.frames.split(",") if x.strip()]
                    got, err = extract_frames_for_entry(r, times, ffmpeg=args.ffmpeg)
                    extra.extend(["## 9. 录像抽帧（本地 MP4，L0 层）", ""])
                    extra.extend([f"- 抽帧失败：{err}"] if err else [f"- {t:.1f}s → {p}" for t, p in got])
                    extra.append("")
                if extra:
                    b_txt += "\n\n" + "\n".join(extra)
                briefs.append(b_txt)

            text = ("\n\n" + "=" * 72 + "\n\n").join(briefs)

        if not _deliver_brief(text, args.out, args.clip):
            return 1
        if not args.no_mark:
            if args.analysis is not None:
                mark_analyzed_state(run_keys=[matched_run["run_key"]] if matched_run else None,
                                    run_ts=analyses[aid].get("window_start_epoch_ms"), ac_ids=[aid])
            else:
                # 先同步关联的 Route 3，再消费全源待办；后一步失败仍可不加 --force 重试。
                r3_keys = [r["_matched_route3_key"] for r in targets if r.get("_matched_route3_key")]
                if r3_keys:
                    mark_coach_state_analyzed(r3_keys, sync_runs=False)
                ac_ids = [r["ac_analysis_id"] for r in targets if r.get("ac_analysis_id")]
                mark_analyzed_state(run_keys=[r["run_key"] for r in targets],
                                    run_ts=max(r["window_start_epoch_ms"] for r in targets),
                                    ac_ids=ac_ids or None)
        return 0
    finally:
        cache.save()


if __name__ == "__main__":
    raise SystemExit(main())
