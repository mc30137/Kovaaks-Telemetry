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
import glob
import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
from collections import Counter
from contextlib import ExitStack, contextmanager
from datetime import datetime, timedelta, timezone
from pathlib import Path, PureWindowsPath
from typing import Any, Dict, Iterator, List, Optional, Tuple

import kinematics as km
import perf_parser as pp
import sce_parser
import sources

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
    ("post_reversal_speed_ratio", "折返后150ms拉速比", "变向后峰值/全局长速，>1.35 易拉过头"),
    ("lr_speed_ratio", "左右跟靶对称比", "左向均速/右向均速，越接近 1.00 越对称"),
    ("overshot_ratio", "过射占比", "OverShots / 总射击（如有击杀）"),
]

DOMAIN_METRICS = {
    "flicking": METRIC_META_FLICK,
    "dynamic_clicking": METRIC_META_DYNAMIC,
    "target_switching": METRIC_META_SWITCHING,
    "continuous_tracking": METRIC_META_TRACKING,
}


def load_json(path: str, default: Any = None) -> Any:
    try:
        with open(path, encoding="utf-8") as f:
            return json.load(f)
    except Exception:
        return default


def read_state() -> Dict[str, Any]:
    return load_json(STATE_FILE, {}) or {}


def save_state(state: Dict[str, Any]) -> None:
    tmp = STATE_FILE + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(state, f, ensure_ascii=False, indent=2)
    os.replace(tmp, STATE_FILE)


def pending_runs(runs, st, last_ts):
    """迁移时保留旧版截止点，此后按逐局记录筛选，允许倒序或跨场景复盘。"""
    floor = st.get("legacy_analyzed_through_ms", last_ts) or 0
    done = set(st.get("history_keys", []))
    # Route 3 与全源列表的起始时间可能有秒级差异，沿用 sources 的同场景合并容差。
    by_scenario = {}
    for run in runs:
        by_scenario.setdefault((run.get("scenario") or "").strip().lower(), []).append(run)
    for scenario, starts in st.get("route3_reviewed_starts", {}).items():
        group = by_scenario.get(scenario, [])
        for start in starts:
            matches = [r for r in group if abs(r["window_start_epoch_ms"] - start) <= 4000]
            if len(matches) == 1:
                done.add(matches[0]["run_key"])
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


def fmt_num(v: Any, unit: str = "") -> str:
    if v is None:
        return "—"
    if isinstance(v, float):
        if abs(v) >= 1000:
            return f"{v:,.0f}{unit}"
        if abs(v) >= 100:
            return f"{v:.0f}{unit}"
        if abs(v) >= 1:
            return f"{v:.2f}{unit}"
        return f"{v:.3f}{unit}"
    return f"{v}{unit}"


def _fmt_streak_ms(v: Any) -> str:
    """把 `max_on_target_streak_ms`（毫秒）渲染为秒；缺失/0 时返回 `—`。

    旧存档（v1.2.2 及更早）该字段恒为 0，简报里必须显式区分「无样本」与「0 秒锁靶」，
    避免把历史存档直接读成退步。
    """
    if not isinstance(v, (int, float)) or isinstance(v, bool):
        return "—"
    if v <= 0:
        return "—"
    return f"{v / 1000.0:.2f}s"


def local_time_iso(iso: Optional[str]) -> str:
    if not iso:
        return "—"
    try:
        dt = datetime.fromisoformat(iso.replace("Z", "+00:00")).astimezone(CST)
        return dt.strftime("%Y-%m-%d %H:%M")
    except Exception:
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
    return [
        "## 0. 给模型的指令",
        "",
        "你是 KovaaK's 瞄准教练。下面是从本机遥测/Raw Input 算出的确定性证据，"
        "**只能使用其中的数字与结论，不许推测、不许编造任何未出现的数值或场景名**。"
        "术语用中文社群说法：甩枪(flick)、停稳(settle)、转火(target switching)、跟靶(tracking)，不要写英文原词。"
        "输出格式固定四段：① 一句话结论（含最关键的 1 个数字）；② 2-3 条问题，每条必须引用本简报里的数字，"
        "并说明它和命中/空枪/得失分的关系；③ 下次练什么：给具体场景名与剂量（几局/几分钟/盯哪个指标/允许退多少）；"
        "④ 一条“这次不要做什么”。证据不足的地方直接说“这局看不出来”，不要补全。",
        "",
    ]


# ---------------------------------------------------------------------------
# Aiming Cookie legacy compatibility (preserves exact #240 §7 numbers)
# ---------------------------------------------------------------------------

def _ac_analysis_dir(aid: int) -> str:
    return os.path.join(ROOT, "analyses", str(aid))


def _ac_read_facts(aid: int) -> Tuple[Dict[str, Any], List[str]]:
    ev = load_json(os.path.join(_ac_analysis_dir(aid), "evidence.json"), {}) or {}
    facts: Dict[str, Any] = {}
    for sec in (ev.get("canonical_run_facts") or {}).get("sections") or []:
        facts.update(sec.get("facts") or {})
    lims = list((ev.get("canonical_run_facts") or {}).get("limitations") or [])
    return facts, lims


def _ac_read_stats_txt(aid: int) -> Optional[Dict[str, int]]:
    path = os.path.join(_ac_analysis_dir(aid), "stats.txt")
    if not os.path.exists(path):
        return None
    shots = hits = kills = 0
    try:
        with open(path, encoding="utf-8", errors="ignore") as f:
            hdr = f.readline()
            if "Kill #" not in hdr:
                return None
            for line in f:
                parts = line.strip().split(",")
                if len(parts) < 9:
                    continue
                try:
                    kills += 1
                    shots += int(float(parts[5]))
                    hits += int(float(parts[6]))
                except ValueError:
                    continue
    except Exception:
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
    else:
        out.append("- 本局未触发显著异常规则（指标处于常规波动范围）")

    if r3_data:
        spatial = _route3_spatial_obs(r3_data)
        if spatial:
            out.append("")
            out.append("3D 空间证据（Route 3 · 阈值未校准，仅作受控实验假设）：")
            for o in spatial:
                out.append(f"- [{o['severity']}] {o['meaning']}（信号 {o['signal']}；指标 {', '.join(o['refs'])}）")

    out.extend(["", "## 4b. 事件级线索", ""])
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
    out.append(f"- 编号：{id_tag}")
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
    r3_data, r3_lines, r3_match_key = _load_route3_telemetry_section_with_key(scenario, target_w0)
    if r3_match_key:
        run_entry["_matched_route3_key"] = r3_match_key

    out.append("")
    out.extend(_build_domain_clues(domain, ev, obs, r3_data=r3_data))

    if r3_lines:
        out.append("")
        out.extend(r3_lines)

    out.extend(["", "## 5. 证据边界", ""])
    if r3_data and _route3_is_valid_3d(r3_data):
        lims = ["route3_3d_telemetry_available（已接入 500Hz UE4 3D 靶面空间坐标与 1000Hz RawInput 遥测）"]
    elif r3_data:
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

COACH_STATE_FILE = os.path.join(BASE_DIR, "state", "coach_state.json")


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
            or name.endswith(".") or ".." in name or PureWindowsPath(name).is_reserved()
            or any(ch in '<>:"/\\|?*' or ord(ch) < 32 for ch in name)):
        raise ValueError("歌单名必须是合法文件名，不能包含路径、设备名或 ..")


def _playlist_key_pairs(directory: Path) -> List[Tuple[str, str]]:
    pairs = [("scenario_name", "play_Count"), ("scenarioName", "playCount")]
    for path in sorted(directory.glob("*.json")):
        if not path.is_file() or path.is_symlink():
            continue
        try:
            with path.open(encoding="utf-8-sig") as f:
                sample = json.load(f)
        except (OSError, ValueError):
            continue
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


def _sibling_tmp(path: Path, cleanup: ExitStack) -> Path:
    """在同一文件系统内暂存，以便原子替换；失败或成功均清理临时文件。"""
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, suffix=".tmp", delete=False) as f:
        tmp = Path(f.name)
    cleanup.callback(tmp.unlink, missing_ok=True)
    return tmp


def _stage_json(path: Path, data: Dict[str, Any], cleanup: ExitStack) -> Path:
    tmp = _sibling_tmp(path, cleanup)
    with tmp.open("w", encoding="utf-8") as f:
        json.dump(data, f, ensure_ascii=False, indent=2)
    return tmp


@contextmanager
def _coach_state_write_lock(ledger: Path) -> Iterator[None]:
    """串行化 Python 端对同一账本的读改写，避免处方与分析标记互相覆盖。"""
    ledger.parent.mkdir(parents=True, exist_ok=True)
    if os.name == "nt":
        # 独占临时文件随句柄关闭自动删除，进程异常退出也会释放。
        try:
            fd = os.open(str(ledger) + ".lock.tmp", os.O_CREAT | os.O_EXCL | os.O_RDWR | os.O_TEMPORARY)
        except FileExistsError as exc:
            raise OSError("教练账本正在写入，请稍后重试") from exc
    else:
        import fcntl
        fd = os.open(str(ledger.parent), os.O_RDONLY)
    try:
        if os.name != "nt":
            fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        os.close(fd)


def write_kovaaks_playlist_and_prescription(
    playlist_name: str, diagnosis_focus: str, items: List[Dict[str, Any]],
    state_path: Optional[str] = None, playlists_dirs: Optional[List[str]] = None,
) -> Dict[str, Any]:
    """按各歌单目录的原生格式写入，最后原子提交含完整历史的处方账本。"""
    _validate_playlist_name(playlist_name)
    if not isinstance(diagnosis_focus, str) or not diagnosis_focus.strip():
        raise ValueError("请填写本轮诊断焦点")
    focus = diagnosis_focus.strip()
    items = _prescription_items(items)
    dirs = resolve_kovaaks_playlists_dirs() if playlists_dirs is None else playlists_dirs
    paths = list(dict.fromkeys(Path(d).absolute() / (playlist_name + ".json") for d in dirs))
    if not paths:
        raise ValueError("未找到歌单目录")
    ledger = Path(state_path or COACH_STATE_FILE).absolute()
    for path in [ledger] + paths:
        if path.resolve() != path:
            raise ValueError(f"输出路径发生重定向：{path}")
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

        # 仅在账本尚不存在时初始化。解析失败时保留原文件与所有原生歌单。
        try:
            with ledger.open(encoding="utf-8-sig") as f:
                state = json.load(f)
        except FileNotFoundError:
            state = {}
        if not isinstance(state, dict):
            raise ValueError("处方账本顶层必须是 JSON 对象")
        state.setdefault("schema_version", 1)
        state.setdefault("exported", {})
        state.setdefault("analyzed", {})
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
        day = datetime.fromtimestamp(ts_ms / 1000.0, tz=timezone.utc).strftime("%Y-%m-%d")
        return f"{day}/{fname}"
    return fname


def _analyzed_records(value: Any) -> Dict[str, Any]:
    """读取 GUI 也接受的历史格式；无法识别时绝不把原账本当空文件写回。"""
    records: Dict[str, Any] = {}

    def add(key: str, record: Any) -> None:
        if not isinstance(key, str) or not key.strip():
            raise ValueError("教练账本含无效的对局标识")
        key = key.strip().replace("\\", "/")
        if isinstance(record, dict):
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
    try:
        with open(COACH_STATE_FILE, encoding="utf-8-sig") as f:
            st = json.load(f)
    except FileNotFoundError:
        st = {}
    if not isinstance(st, dict):
        raise ValueError("教练账本顶层必须是 JSON 对象")
    st.setdefault("schema_version", 1)
    st.setdefault("updated_at", "")
    st.setdefault("exported", {})
    analyzed = _analyzed_records(st.get("analyzed", {}))
    for key, record in _analyzed_records(st.pop("analyzed_files", {})).items():
        analyzed.setdefault(key, record)
    st["analyzed"] = analyzed
    return st


def mark_coach_state_analyzed(session_keys: List[str], summary: str = "", *, sync_runs: bool = True) -> Tuple[int, int]:
    """将已分析对局的 session_key 回写至 state/coach_state.json 与 manifest.json，供 GUI 点亮「已分析」。

    返回 `(本次新增标记局数, 累计已分析总览局数)`。
    """
    with _coach_state_write_lock(Path(COACH_STATE_FILE)):
        result = _mark_coach_state_analyzed(session_keys, summary)
    if sync_runs and session_keys:
        # 手动标记也按实际报告时间回写，不能把复制文件的时间当成对局时间。
        wanted = {key.strip().replace("\\", "/") for key in session_keys}
        starts = []
        for root in _route3_session_dirs():
            for fp in glob.iglob(os.path.join(root, "**", "*.json"), recursive=True):
                if os.path.basename(fp) not in wanted and _route3_session_key(fp, {}) not in wanted:
                    continue
                data = load_json(fp)
                if not isinstance(data, dict) or not isinstance(data.get("session_meta"), dict):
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
    tmp = COACH_STATE_FILE + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(st, f, ensure_ascii=False, indent=2)
    os.replace(tmp, COACH_STATE_FILE)

    # 同步回写 exported_sessions/manifest.json（若存在），保持清单状态与账本一致
    manifest_path = os.path.join(BASE_DIR, "exported_sessions", "manifest.json")
    manifest = load_json(manifest_path, None)
    if isinstance(manifest, dict) and isinstance(manifest.get("sessions"), list):
        key_set = set(cleaned)
        base_set = {os.path.basename(k) for k in cleaned}
        changed = False
        for item in manifest["sessions"]:
            if not isinstance(item, dict):
                continue
            sk = str(item.get("session_key") or "").strip().replace("\\", "/")
            rel = str(item.get("exported_rel_path") or "").strip().replace("\\", "/")
            bname = os.path.basename(sk or rel)
            if sk in key_set or rel in key_set or (bname and bname in base_set):
                if not item.get("analyzed"):
                    item["analyzed"] = True
                    changed = True
                if not item.get("analyzed_at"):
                    item["analyzed_at"] = now_iso
                    changed = True
        if changed:
            manifest["updated_at"] = now_iso
            m_tmp = manifest_path + ".tmp"
            with open(m_tmp, "w", encoding="utf-8") as f:
                json.dump(manifest, f, ensure_ascii=False, indent=2)
            os.replace(m_tmp, manifest_path)

    return newly_marked, len(analyzed_map)


def collect_route3_keys_in_dir(root_dir: str) -> List[str]:
    """递归收集指定目录下的全部 Route 3 会话 `session_key`（去重、排除 manifest.json）。"""
    if not root_dir or not os.path.isdir(root_dir):
        return []
    keys: List[str] = []
    seen = set()
    for fp in sorted(glob.glob(os.path.join(root_dir, "**", "*.json"), recursive=True)):
        if os.path.basename(fp).lower() == "manifest.json" or fp.lower().endswith(".replay.json"):
            continue
        data = load_json(fp, None)
        if not isinstance(data, dict) or "session_meta" not in data:
            continue
        skey = _route3_session_key(fp, data)
        if skey not in seen:
            seen.add(skey)
            keys.append(skey)
    return keys


# Route 3 会话坐标系契约（见 Kovaaks Telemetry AGENTS.md 4.3）：
# - 实机 3D 遥测：target_centric_normalized_radius_1 / view_aligned_target_plane_normalized_uv
# - RawInput 离线回填：backfilled_rawinput_only_no_3d_target_pos（u/v/r 全为 0.0 占位，
#   消费端禁止将其视为有效 3D 命中落点）
ROUTE3_VALID_3D_COORDS = (
    "target_centric_normalized_radius_1",
    "view_aligned_target_plane_normalized_uv",
)
ROUTE3_BACKFILL_COORD = "backfilled_rawinput_only_no_3d_target_pos"
# 已知合成/演示会话的 scenario_hash 标记（AGENTS.md 2.2：2026-11-21 为 GUI 演示合成数据）：
# - live_telemetry_verify：--capture-live 2 秒合成捕获
# - a8f9d2c1e4b5：ww5t Voltaic Slightly Larger Full60s 142 发演示会话
ROUTE3_SYNTHETIC_HASHES = {"live_telemetry_verify", "a8f9d2c1e4b5"}


def _route3_ts_to_epoch_ms(ts: Any) -> Optional[int]:
    """把 session_meta.timestamp_utc 解析为 Unix 毫秒。

    兼容三种历史格式：ISO-8601 UTC 字符串（新契约）、纯数字毫秒字符串
    （旧 .perf 直写）、数字+Z 的秒级兜底字符串；小于 1e11 的数值按秒解释。
    解析失败返回 None，由调用方回退到文件 mtime。
    """
    if ts is None:
        return None
    if isinstance(ts, (int, float)):
        v = int(ts)
        return v if v >= 100_000_000_000 else v * 1000
    s = str(ts).strip()
    if not s:
        return None
    core = s[:-1] if s.endswith("Z") else s
    if core.isdigit():
        v = int(core)
        return v if v >= 100_000_000_000 else v * 1000
    try:
        dt = datetime.fromisoformat(s.replace("Z", "+00:00"))
        if dt.tzinfo is None:
            dt = dt.replace(tzinfo=timezone.utc)
        return int(dt.timestamp() * 1000)
    except ValueError:
        return None


def _route3_is_valid_3d(data: Dict[str, Any]) -> bool:
    """判定 Route 3 会话是否具备有效 3D 靶面落点数据。

    排除：RawInput 回填坐标系、零射击会话、--capture-live 合成标记、
    以及坐标系被误标但落点全零的防御情形。
    """
    if not isinstance(data, dict) or data.get("schema_version") != "1.0.0":
        return False
    meta = data.get("session_meta") or {}
    hm = data.get("accuracy_heatmap") or {}
    if (hm.get("coordinate_system") or "") not in ROUTE3_VALID_3D_COORDS:
        return False
    ic = meta.get("integrity_check") or {}
    if ic.get("incomplete_frame_data"):
        return False
    if (ic.get("perf_file_matched") or ic.get("official_shots_fired")) and any(
        ic.get("telemetry_shots_" + field, 0) != ic.get("official_shots_" + field, 0)
        for field in ("fired", "hit")
    ):
        return False
    if not (ic.get("telemetry_shots_fired") or 0) > 0:
        return False
    if meta.get("scenario_hash") in ROUTE3_SYNTHETIC_HASHES:
        return False
    shots = data.get("shot_events") or []
    if shots and all((s.get("u_norm") == 0 and s.get("v_norm") == 0) for s in shots):
        return False
    return True


def _route3_is_continuous_tracking(data: Dict[str, Any]) -> bool:
    """判定 Route 3 会话是否为连续光束跟靶会话。

    同时兼容两代导出：
    - 任务包 E 起显式携带 `is_beam_tracking_session=true`（`shot_events` 被置空）；
    - 历史 JSON 通过 `telemetry_shots_fired >= 500` 或 `shot_events >= 500` 判定。
    仅当 `tracking_analysis.applicable` 为真时返回 True，以便区分连续跟靶与光束转火。
    """
    if not isinstance(data, dict):
        return False
    if not (data.get("tracking_analysis") or {}).get("applicable"):
        return False
    if data.get("is_beam_tracking_session"):
        return True
    ic = ((data.get("session_meta") or {}).get("integrity_check") or {})
    shots_fired = ic.get("telemetry_shots_fired", 0) or 0
    shot_events = data.get("shot_events") or []
    return bool(shots_fired >= 500 or len(shot_events) >= 500)


# ---------------------------------------------------------------------------
# 第 4 节 3D 空间证据规则阈值（尚未经过正式校准，只用于生成“值得做一次受控实验”的假设）。
# 阈值口径经一轮独立审校后调整（详见 docs 交接说明）：
# - 偏心象限：遥测开火数 >= 80 发；象限占比需同时越过 10pp 判定阈值与 95% 抽样噪声下界
#   （n 发时噪声约 196*sqrt(0.1875/n) pp，n=80 已接近 9.5pp，故小样本不会被 10pp 误判）；
#   若命中质心几乎居中（< 0.05R）却出现单象限堆量，提高到 12pp 才算偏置，避免自相矛盾。
# - 点击前牵拉：静态点击用「或」（漂移 >= 0.10R 或 诱发空枪 >= 3）；
#   动态点射/行进开火改用「且」（幅度 + 诱发空枪 + 存在单一主导方向），剥离合法行进位移；
#   连续跟靶（含 250 发以上的点射跟靶）的 tick 不是真实点击，直接跳过。
# - 跟靶速度增益：0.90~1.12 视为均值匹配，另用 p25/p75 四分位判据识别
#   “靠过冲与掉速正负抵消凑出正常均值”的伪稳定局。
# ---------------------------------------------------------------------------
ROUTE3_QUAD_MIN_SHOTS = 80
ROUTE3_QUAD_GAP_PCT = 10.0
ROUTE3_QUAD_GAP_PCT_CENTERED = 12.0  # 命中质心 < 0.05R 时的象限堆量阈值
ROUTE3_CENTROID_BIAS_R = 0.15
ROUTE3_MISS_CLUE_MIN = 8             # 擦边脱靶质心提示所需最少脱靶发数
ROUTE3_PULL_FLAG_R = 0.10
ROUTE3_PULL_FLAG_COUNT = 3
ROUTE3_PULL_STABLE_R = 0.05
ROUTE3_BEAM_MIN_SHOTS = 250          # applicable 且开火 >= 250 视为光束/点射跟靶，跳过牵拉
ROUTE3_DYNAMIC_SPREAD_STD = 0.65     # 落点横向/纵向标准差 >= 0.65 视为动态点射（实测：静态甩枪 ≤0.57，动态点射 ≥0.78）
ROUTE3_DYNAMIC_NAME_HINTS = ("pasu", "bounce", "popcorn", "floating", "arc")
ROUTE3_GAIN_LOW = 0.90
ROUTE3_GAIN_HIGH = 1.12
ROUTE3_GAIN_MIN_VALID = 0.20         # 增益低于此值说明本局没有持续跟靶段（解算退化，不作欠跟解读）
ROUTE3_GAIN_P25_DROP = 0.65          # p25 低于此值说明折返/加减速段存在间歇掉速
ROUTE3_GAIN_P75_SURGE = 1.25         # p75 高于此值说明过冲代偿明显
ROUTE3_GAIN_IQR_WIDE = 0.45          # 四分位距过宽 = 忽快忽慢，均值不可信

# 象限英文键到中文展示名（与 accuracy_heatmap.quadrant_distribution_pct 对齐）
ROUTE3_QUAD_CN = {
    "top_right": "右上",
    "top_left": "左上",
    "bottom_left": "左下",
    "bottom_right": "右下",
}


def _route3_dir_words(u: Optional[float], v: Optional[float], thr: float = 0.05) -> str:
    """把归一化偏移量转成中文方位词；两个分量都小于阈值时返回“基本居中”。"""
    words = []
    if isinstance(u, (int, float)) and abs(u) >= thr:
        words.append("偏右" if u > 0 else "偏左")
    if isinstance(v, (int, float)) and abs(v) >= thr:
        words.append("偏上" if v > 0 else "偏下")
    return "".join(words) if words else "基本居中"


def _route3_gain_quartiles(tr: Dict[str, Any]) -> Tuple[Optional[float], Optional[float], Optional[float]]:
    """取跟靶增益的 (p25, p75, iqr)；字段缺失或格式异常时全部返回 None。"""
    raw = tr.get("velocity_gain_p25_p75")
    if not isinstance(raw, (list, tuple)) or len(raw) < 2:
        return None, None, None
    p25, p75 = raw[0], raw[1]
    if not (isinstance(p25, (int, float)) and isinstance(p75, (int, float))):
        return None, None, None
    return float(p25), float(p75), float(p75) - float(p25)



def _route3_peer_stats(target: Dict[str, Any]) -> Dict[str, Any]:
    """取同场景其它有效 3D 会话（最近 ≤20 局）的中位数，作为本局空间证据的参照。

    只统计 `_route3_is_valid_3d` 为真的会话，因此 RawInput 回填的占位 0.0 与合成
    演示数据不会进入参照系；跟靶增益额外要求 `tracking_analysis.applicable`
    为真，避免把不适用场景的 0.0 当成“增益很低”。
    """
    meta = target.get("session_meta") or {}
    name = (meta.get("scenario_name") or "").strip().lower()
    cur_ts = meta.get("timestamp_utc")
    peers: List[Dict[str, Any]] = []
    if name:
        for _ts, d in _collect_route3_sessions():
            m = d.get("session_meta") or {}
            if (m.get("scenario_name") or "").strip().lower() != name:
                continue
            if cur_ts is not None and m.get("timestamp_utc") == cur_ts:
                continue  # 排除本局自身，避免自比对
            if not _route3_is_valid_3d(d):
                continue
            peers.append(d)
    peers = peers[-20:]

    def med(vals: List[Any]) -> Optional[float]:
        nums = [float(v) for v in vals if isinstance(v, (int, float))]
        return statistics.median(nums) if nums else None

    hms = [(d.get("accuracy_heatmap") or {}) for d in peers]
    cds = [((d.get("smoothness_and_mechanics") or {}).get("click_disturbance") or {}) for d in peers]
    trs = [(d.get("tracking_analysis") or {}) for d in peers]
    return {
        "count": len(peers),
        "hit_u": med([(h.get("hit_centroid") or {}).get("u") for h in hms]),
        "hit_v": med([(h.get("hit_centroid") or {}).get("v") for h in hms]),
        "drift": med([c.get("avg_pre_click_12ms_drift_norm") for c in cds]),
        "gain": med([t.get("velocity_gain_mean") for t in trs if t.get("applicable")]),
    }


def _route3_spatial_obs(data: Dict[str, Any]) -> List[Dict[str, Any]]:
    """把 3D 靶面证据转成第 4 节格式的观察项（偏心象限 / 点击前牵拉 / 跟靶速度增益）。

    降级口径（与 4b 节严格一致，不得越权解读）：
    - 合成/演示会话（`scenario_hash` 命中 `ROUTE3_SYNTHETIC_HASHES`）：不产出任何
      3D 空间结论，只标注会话性质；
    - RawInput 回填会话（`backfilled_rawinput_only_no_3d_target_pos`）：`u_norm /
      v_norm / r_norm` 与象限占比均为占位值（象限常被填成 25/25/25/25），
      因此偏心象限与点击前牵拉一律不出结论，仅保留跟靶同步动力学（若适用）；
    - 连续光束跟靶会话：约 10~20ms 的光束 tick 不是真实点击，点击前牵拉指标
      无物理意义，按 AGENTS.md 2.4 的既定口径直接跳过。

    判定口径（经一轮独立审校后定稿）：
    - 象限：占比需同时越过 10pp 判定阈值与 95% 抽样噪声下界；命中质心极居中
      （< 0.05R）时阈值抬到 12pp，避免“质心在中心却单象限堆量”的自相矛盾；
    - 擦边脱靶质心只作为规则 1 的尾部括注线索，不参与主触发（脱靶里混有换靶/瞬移伪影）；
    - 牵拉：静态点击用「或」，动态点射/行进开火用「且」（幅度 + 诱发空枪 + 单一主导方向）；
    - 增益：均值区间之外再看 p25/p75 四分位，识别正负抵消的伪稳定局。
    """
    if not isinstance(data, dict) or data.get("schema_version") != "1.0.0":
        return []

    meta = data.get("session_meta") or {}
    hm = data.get("accuracy_heatmap") or {}
    ic = meta.get("integrity_check") or {}
    coord = hm.get("coordinate_system") or "unknown"
    tr = data.get("tracking_analysis") or {}
    cd = (data.get("smoothness_and_mechanics") or {}).get("click_disturbance") or {}
    scenario_low = (meta.get("scenario_name") or "").strip().lower()

    if meta.get("scenario_hash") in ROUTE3_SYNTHETIC_HASHES:
        return [{
            "severity": "info",
            "meaning": "本会话为合成/演示数据，3D 偏心象限与点击前牵拉不可用于诊断（降级跳过）",
            "signal": f"scenario_hash={meta.get('scenario_hash')}, coordinate_system={coord}",
            "refs": ["session_meta.scenario_hash"],
        }]

    valid_3d = _route3_is_valid_3d(data)
    shots = ic.get("telemetry_shots_fired") or 0
    hits = ic.get("telemetry_shots_hit") or 0
    # 光束/点射跟靶：“点击”其实是光束 tick，牵拉指标无物理意义；
    # 判定函数与长期画像共用，避免同一局在两处被归到不同题型。
    beam_like = _route3_is_beam_like(data)
    obs: List[Dict[str, Any]] = []
    # 同场景参照只统计有效 3D 会话，回填局自身不参与，避免占位 0.0 污染中位数。
    peer = _route3_peer_stats(data) if valid_3d else {"count": 0}

    if not valid_3d:
        if coord == ROUTE3_BACKFILL_COORD:
            meaning = (
                "本局为 RawInput 回填会话（无 3D 靶点坐标）：偏心象限与点击前牵拉的归一化值均为占位，"
                "不作空间诊断；甩枪/平滑度与跟靶同步动力学仍由真实鼠标轨迹解算，可继续引用"
            )
        else:
            meaning = (
                f"本局无有效 3D 落点（coordinate_system={coord}，遥测开火 {shots} 发）："
                "偏心象限与点击前牵拉不可用"
            )
        obs.append({
            "severity": "info",
            "meaning": meaning,
            "signal": f"coordinate_system={coord}, telemetry_shots_fired={shots}",
            "refs": ["accuracy_heatmap.coordinate_system"],
        })
    else:
        peer_head = (
            f"，同场景前 {peer['count']} 局中位参照"
            if peer.get("count") else
            "，同场景暂无其它有效 3D 会话可作参照"
        )

        # --- 规则 1：3D 偏心象限（无论是否触发都给出结论，避免“没写=没查”） -----
        quad = hm.get("quadrant_distribution_pct") or {}
        hc = hm.get("hit_centroid") or {}
        hu, hv = hc.get("u"), hc.get("v")
        q_items = [(ROUTE3_QUAD_CN.get(k, k), float(v)) for k, v in quad.items() if isinstance(v, (int, float))]
        dom_cn, dom_pct = max(q_items, key=lambda x: x[1]) if q_items else ("—", 0.0)
        bias_r = ((hu or 0.0) ** 2 + (hv or 0.0) ** 2) ** 0.5
        gap = dom_pct - 25.0
        # 95% 抽样噪声下界：n 发时象限占比的标准误约 sqrt(0.1875/n)，乘 1.96 得 pp。
        noise_pp = 196.0 * (0.25 * 0.75 / shots) ** 0.5 if shots else 99.0
        gap_thr = max(ROUTE3_QUAD_GAP_PCT, noise_pp)
        if bias_r < 0.05:
            # 质心几乎居中却单象限堆量，多半是出靶序列偏侧造成的采样起伏，抬高门槛。
            gap_thr = max(gap_thr, ROUTE3_QUAD_GAP_PCT_CENTERED)

        # 擦边脱靶质心：只作为尾部括注线索（脱靶里混有击杀瞬移/换靶的远距伪影）。
        miss_clue = ""
        miss_count = max(0, int(shots) - int(hits))
        mc = hm.get("miss_centroid") or {}
        mu, mv = mc.get("u"), mc.get("v")
        miss_r = ((mu or 0.0) ** 2 + (mv or 0.0) ** 2) ** 0.5
        rz = hm.get("radial_zone_pct") or {}
        near_pct = rz.get("near_miss_1.0_to_1.5") or 0.0
        far_pct = rz.get("far_miss_gt_1.5") or 0.0
        if miss_count >= ROUTE3_MISS_CLUE_MIN and 1.0 < miss_r <= 1.5 and near_pct > far_pct:
            miss_clue = (
                f"；擦边脱靶质心{_route3_dir_words(mu, mv)}（r={fmt_num(miss_r)}R，{miss_count} 发，"
                f"近距脱靶 {fmt_num(near_pct)}% 多于远距 {fmt_num(far_pct)}%）"
            )

        if shots < ROUTE3_QUAD_MIN_SHOTS:
            obs.append({
                "severity": "info",
                "meaning": (
                    f"3D 偏心象限：本局遥测开火仅 {shots} 发（< {ROUTE3_QUAD_MIN_SHOTS}），"
                    f"象限占比噪声过大（实测主导{dom_cn} {fmt_num(dom_pct)}%），暂不判断偏向"
                ),
                "signal": f"shots={shots}, dominant_quadrant={dom_cn} {fmt_num(dom_pct)}%",
                "refs": ["accuracy_heatmap.quadrant_distribution_pct"],
            })
        elif gap >= gap_thr or bias_r >= ROUTE3_CENTROID_BIAS_R:
            # 两条触发路径要分别写清：质心路径可能在象限占比只有 +6pp 时就成立，
            # 若只写“阈值 10pp”会让读者以为判定自相矛盾。
            why: List[str] = []
            if bias_r >= ROUTE3_CENTROID_BIAS_R:
                why.append(f"质心偏置 {fmt_num(bias_r)}R ≥ {fmt_num(ROUTE3_CENTROID_BIAS_R)}R")
            if gap >= gap_thr:
                why.append(f"{dom_cn}占比 +{fmt_num(gap)}pp ≥ 阈值 {fmt_num(gap_thr)}pp")
            obs.append({
                "severity": "info",
                "meaning": (
                    f"3D 偏心象限：命中质心{_route3_dir_words(hu, hv)}"
                    f"（u={fmt_num(hu)}, v={fmt_num(hv)}, r={fmt_num(bias_r)}R），"
                    f"{dom_cn}占 {fmt_num(dom_pct)}%（+{fmt_num(gap)}pp，阈值 {fmt_num(gap_thr)}pp）"
                    f"{peer_head}；触发条件：{'；'.join(why)}；"
                    f"收枪点略偏单侧，可做一次“停稳回正”受控实验{miss_clue}"
                ),
                "signal": (
                    f"hit_centroid r={fmt_num(bias_r)}R, dominant_quadrant={dom_cn} {fmt_num(dom_pct)}%, "
                    f"gap={fmt_num(gap)}pp/{fmt_num(gap_thr)}pp, shots={shots}"
                ),
                "refs": ["accuracy_heatmap.hit_centroid", "accuracy_heatmap.quadrant_distribution_pct"],
            })
        else:
            if gap <= noise_pp:
                quiet_txt = f"抽样噪声 ±{fmt_num(noise_pp)}pp 内"
            else:
                quiet_txt = f"虽超出抽样噪声 ±{fmt_num(noise_pp)}pp，但未达判定阈值 {fmt_num(gap_thr)}pp"
            obs.append({
                "severity": "info",
                "meaning": (
                    f"3D 偏心象限：命中质心 r={fmt_num(bias_r)}R（<{fmt_num(ROUTE3_CENTROID_BIAS_R)}R），"
                    f"主导{dom_cn} {fmt_num(dom_pct)}%（+{fmt_num(gap)}pp，{quiet_txt}）"
                    f"{peer_head}，本局无显著偏置，记为稳定特征{miss_clue}"
                ),
                "signal": f"hit_centroid r={fmt_num(bias_r)}R, dominant_quadrant={dom_cn} {fmt_num(dom_pct)}%, shots={shots}",
                "refs": ["accuracy_heatmap.hit_centroid", "accuracy_heatmap.quadrant_distribution_pct"],
            })

        # --- 规则 2：点击前牵拉（静态点击「或」，动态点射「且」，光束跟靶跳过） -----
        drift = cd.get("avg_pre_click_12ms_drift_norm")
        pulls = cd.get("click_tension_induced_misses_count") or 0
        pdir = cd.get("dominant_pull_direction") or "none"
        spread = hm.get("spread_std") or {}
        u_std, v_std = spread.get("u_std"), spread.get("v_std")
        dynamic_like = (
            (isinstance(u_std, (int, float)) and u_std >= ROUTE3_DYNAMIC_SPREAD_STD)
            or (isinstance(v_std, (int, float)) and v_std >= ROUTE3_DYNAMIC_SPREAD_STD)
            or any(k in scenario_low for k in ROUTE3_DYNAMIC_NAME_HINTS)
        )
        peer_drift = (
            f"，同场景中位 {fmt_num(peer.get('drift'))}R"
            if isinstance(peer.get("drift"), (int, float)) else ""
        )

        if beam_like:
            obs.append({
                "severity": "info",
                "meaning": (
                    "点击前牵拉：连续跟靶约 10~20ms 光束计数非真实点击，无点击力学含义，"
                    "按口径跳过（不采信 4b 牵拉值）"
                ),
                "signal": f"beam_like=True, click_disturbance_drift={fmt_num(drift)}R（不采信）",
                "refs": ["tracking_analysis.applicable"],
            })
        elif isinstance(drift, (int, float)):
            if dynamic_like:
                # 行进开火自带 0.05~0.09R 合法位移基线，必须“幅度 + 空枪 + 单一方向”同时成立。
                flagged = drift >= ROUTE3_PULL_FLAG_R and pulls >= ROUTE3_PULL_FLAG_COUNT and pdir not in ("none", "", None)
            else:
                flagged = drift >= ROUTE3_PULL_FLAG_R or pulls >= ROUTE3_PULL_FLAG_COUNT
            if flagged:
                if dynamic_like:
                    meaning = (
                        f"点击前牵拉：移动中开火下仍有 {fmt_num(drift)}R 漂移与 {pulls} 发牵拉空枪，"
                        f"且方向单一（{pdir}）{peer_drift}；移动位移是合法基线，方向集中才更像发力绷紧，"
                        "可做一次“停稳再扣”对照"
                    )
                else:
                    meaning = (
                        f"点击前牵拉：扣扳机前 12ms 准星漂移 {fmt_num(drift)}R，牵拉诱发空枪 {pulls} 发，"
                        f"主导方向 {pdir}{peer_drift}；若真实存在手部预压/回带，"
                        "降低扣扳机瞬间的手腕发力应能直接减少空枪"
                    )
                obs.append({
                    "severity": "info",
                    "meaning": meaning,
                    "signal": (
                        f"drift={fmt_num(drift)}R, induced_misses={pulls}, dominant_dir={pdir}, "
                        f"dynamic_like={dynamic_like}"
                    ),
                    "refs": [
                        "smoothness_and_mechanics.click_disturbance.avg_pre_click_12ms_drift_norm",
                        "smoothness_and_mechanics.click_disturbance.click_tension_induced_misses_count",
                    ],
                })
            elif drift <= ROUTE3_PULL_STABLE_R and pulls == 0:
                obs.append({
                    "severity": "info",
                    "meaning": f"点击前牵拉仅 {fmt_num(drift)}R 且未诱发空枪（稳定特征，不是本局问题）",
                    "signal": f"drift={fmt_num(drift)}R, induced_misses=0",
                    "refs": ["smoothness_and_mechanics.click_disturbance.avg_pre_click_12ms_drift_norm"],
                })
            elif dynamic_like:
                obs.append({
                    "severity": "info",
                    "meaning": (
                        f"点击前牵拉：移动中开火天然位移 {fmt_num(drift)}R、诱发空枪 {pulls} 发、方向 {pdir}，"
                        f"未同时越过阈值（{fmt_num(ROUTE3_PULL_FLAG_R)}R + {ROUTE3_PULL_FLAG_COUNT} 发 + 单一方向），"
                        "按移动基线处理"
                    ),
                    "signal": f"drift={fmt_num(drift)}R, induced_misses={pulls}, dominant_dir={pdir}, dynamic_like=True",
                    "refs": ["smoothness_and_mechanics.click_disturbance.avg_pre_click_12ms_drift_norm"],
                })
            else:
                obs.append({
                    "severity": "info",
                    "meaning": (
                        f"点击前牵拉：本局 {fmt_num(drift)}R 处 {fmt_num(ROUTE3_PULL_STABLE_R)}~"
                        f"{fmt_num(ROUTE3_PULL_FLAG_R)}R 灰色带（诱发空枪 {pulls}/阈值 "
                        f"{ROUTE3_PULL_FLAG_COUNT} 发），暂不列为问题，仅作跨局留观"
                    ),
                    "signal": f"drift={fmt_num(drift)}R, induced_misses={pulls}, dominant_dir={pdir}",
                    "refs": ["smoothness_and_mechanics.click_disturbance.avg_pre_click_12ms_drift_norm"],
                })

    # --- 规则 3：跟靶速度增益（只要 tracking_analysis 适用就成立，回填会话通常不适用）---
    gain = tr.get("velocity_gain_mean")
    if tr.get("applicable") and isinstance(gain, (int, float)) and 0 < gain < ROUTE3_GAIN_MIN_VALID:
        # 增益接近 0 说明本局几乎没有持续跟靶段（常见于点射/转火场景被标 applicable），
        # 这不是“严重欠跟”，按解算退化处理，避免输出 0.001 覆盖目标速度 0.1% 这种伪结论。
        obs.append({
            "severity": "info",
            "meaning": (
                f"跟靶速度增益：本局增益仅 {fmt_num(gain)}（< {fmt_num(ROUTE3_GAIN_MIN_VALID)}），"
                "说明整局没有可用的持续跟靶段（点射/转火场景的解算退化），"
                "不作欠跟解读；跟靶能力请看专门的光束跟靶场景"
            ),
            "signal": f"velocity_gain_mean={fmt_num(gain)}, applicable=True（退化）",
            "refs": ["tracking_analysis.velocity_gain_mean"],
        })
    elif tr.get("applicable") and isinstance(gain, (int, float)) and gain > 0:
        rev = tr.get("reversal_reaction_latency_ms_avg")
        rmse = tr.get("steady_state_rmse_deg")
        tot = tr.get("time_on_target_pct")
        p25, p75, iqr = _route3_gain_quartiles(tr)
        peer_gain = peer.get("gain")
        peer_txt = f"，同场景中位 {fmt_num(peer_gain)}" if isinstance(peer_gain, (int, float)) else ""
        q_txt = (
            f"，四分位 {fmt_num(p25)}~{fmt_num(p75)}（IQR {fmt_num(iqr)}）"
            if iqr is not None else ""
        )
        dyn = f"折返延迟 {fmt_num(rev)}ms、稳态 RMSE {fmt_num(rmse)}°、在靶 {fmt_num(tot)}%、最长不脱靶 {_fmt_streak_ms(tr.get('max_on_target_streak_ms'))}"

        if gain < ROUTE3_GAIN_LOW:
            drop_txt = (
                f"；p25={fmt_num(p25)} 说明折返/加减速段存在间歇掉速"
                if (p25 is not None and p25 < ROUTE3_GAIN_P25_DROP) else ""
            )
            meaning = (
                f"跟靶速度增益：{fmt_num(gain)} 偏低（仅覆盖目标速度 {fmt_num(gain * 100.0)}%），"
                f"{dyn}{q_txt}{peer_txt}{drop_txt}；后段追赶略滞后，可做一次“降速保平滑”受控实验"
            )
            sig = f"velocity_gain_mean={fmt_num(gain)}, p25={fmt_num(p25)}, reversal_latency={fmt_num(rev)}ms"
        elif gain > ROUTE3_GAIN_HIGH:
            surge_txt = (
                f"；p75={fmt_num(p75)} 说明过冲代偿明显"
                if (p75 is not None and p75 > ROUTE3_GAIN_P75_SURGE) else ""
            )
            meaning = (
                f"跟靶速度增益：{fmt_num(gain)} 偏高（准星速度超出目标 {fmt_num((gain - 1.0) * 100.0)}%），"
                f"{dyn}{q_txt}{peer_txt}{surge_txt}；来回过冲风险高，可试把前馈压回 1.0 观察 RMSE 与在靶率"
            )
            sig = f"velocity_gain_mean={fmt_num(gain)}, p75={fmt_num(p75)}, rmse={fmt_num(rmse)}°"
        elif iqr is not None and (
            iqr >= ROUTE3_GAIN_IQR_WIDE
            or (p25 is not None and p25 < ROUTE3_GAIN_P25_DROP)
            or (p75 is not None and p75 > ROUTE3_GAIN_P75_SURGE)
        ):
            # 均值正常但离散过宽：典型“掉速 + 过冲”正负抵消，均值不可单独采信。
            meaning = (
                f"跟靶速度增益：均值 {fmt_num(gain)} 落在 0.90~1.12，但{q_txt.lstrip('，')}，"
                f"属于掉速与过冲正负抵消的伪稳定{dyn}{peer_txt}；看趋势应以四分位为准，"
                "可专门练折返段的加减速一致性"
            )
            sig = f"velocity_gain_mean={fmt_num(gain)}, p25={fmt_num(p25)}, p75={fmt_num(p75)}, iqr={fmt_num(iqr)}"
        else:
            meaning = (
                f"跟靶速度增益：{fmt_num(gain)} 落在 0.90~1.12 匹配区间（稳定特征）{dyn}{q_txt}{peer_txt}"
            )
            sig = f"velocity_gain_mean={fmt_num(gain)}, iqr={fmt_num(iqr)}"

        obs.append({
            "severity": "info",
            "meaning": meaning,
            "signal": sig,
            "refs": ["tracking_analysis.velocity_gain_mean", "tracking_analysis.steady_state_rmse_deg"],
        })
    return obs


def _compact_shot_csv_rows(data: Dict[str, Any]) -> List[List[str]]:
    """解析 L2/L3 瘦身导出中的 `shot_events_compact_csv` 数据行（跳过标题与代码块围栏）。"""
    raw = data.get("shot_events_compact_csv")
    if not isinstance(raw, str) or not raw.strip():
        return []
    rows: List[List[str]] = []
    in_csv = False
    for line in raw.splitlines():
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
            rows.append(s.split(","))
    return rows


def _route3_is_beam_like(data: Dict[str, Any]) -> bool:
    """判定会话是否为“光束/点射跟靶”（非单发点击，牵拉指标不可采信）。

    覆盖：
    1. 任务包 E 权威字段 `is_beam_tracking_session=true`（含连续跟靶与 `StaticSwitchingVox` 光束转火）；
    2. 连续光束跟靶（`_route3_is_continuous_tracking`）；
    3. `tracking_analysis.applicable` 为真且开火 >= 250 发；
    4. 历史光束逐 tick 会话（`shot_events >= 300` 或紧凑 CSV >= 300 行且四段耗时 `total_ttfs_avg < 35ms`）。
    第 4 节牵拉规则、4b 诊断口径与长期画像“点击牵拉”列共用此判定，避免两处口径分裂。
    """
    if not isinstance(data, dict):
        return False
    if data.get("is_beam_tracking_session"):
        return True
    tr = data.get("tracking_analysis") or {}
    ic = ((data.get("session_meta") or {}).get("integrity_check") or {})
    shots = ic.get("telemetry_shots_fired") or 0
    shot_events = data.get("shot_events") or []
    shot_cnt = len(shot_events) if shot_events else len(_compact_shot_csv_rows(data))
    rf = data.get("reaction_time_funnel_ms") or {}
    ttfs_avg = rf.get("total_ttfs_avg")
    if shot_cnt >= 300 and isinstance(ttfs_avg, (int, float)) and ttfs_avg < 35.0:
        return True
    return bool(_route3_is_continuous_tracking(data) or (tr.get("applicable") and shots >= ROUTE3_BEAM_MIN_SHOTS))


def _iter_route3_reports(session_dirs: List[str]) -> Iterator[Tuple[str, Dict[str, Any]]]:
    """逐份读取主报告，原始对局与导出副本按同一会话键只计一次。"""
    seen_files = set()
    for base_dir in session_dirs:
        for fp in glob.iglob(os.path.join(base_dir, "**", "*.json"), recursive=True):
            fname = os.path.basename(fp)
            if fname.lower() == "manifest.json" or fname.lower().endswith(".replay.json"):
                continue
            dedup_key = _route3_session_key(fp, {})
            if dedup_key in seen_files:
                continue
            data = load_json(fp)
            if not isinstance(data, dict) or data.get("schema_version") != "1.0.0":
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
    if not name or name in (".", ".."):
        return False
    if any(ch in name for ch in ("/", "\\", ":", "\x00")):
        return False
    if ".." in name:
        return False
    if os.path.isabs(name) or os.path.basename(name) != name:
        return False
    return True


def _resolve_file_within_dir(cand_path: str, base_dir: str) -> Optional[str]:
    try:
        base_real = os.path.realpath(base_dir)
        cand_real = os.path.realpath(cand_path)
        if os.path.commonpath([base_real, cand_real]) != base_real:
            return None
    except (OSError, ValueError):
        return None
    if os.path.isfile(cand_real):
        return cand_real
    return None


def _resolve_route3_replay_sidecar_path(report_fp: str, replay_name: Any) -> Optional[str]:
    if not isinstance(replay_name, str) or not replay_name.strip():
        return None
    clean = replay_name.strip()
    if not _is_safe_replay_sidecar_name(clean):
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


def _format_route3_replay_digest_lines(rep_path: str, tier: str = "L2", is_beam: bool = False) -> List[str]:
    """从 `.replay.json` 提取紧凑 2s 节奏时间轴与空枪前 350ms 靶面微距回放，供本地 AI 教练直接阅读。"""
    tier_u = (tier or "L2").strip().upper()
    if tier_u == "L1":
        return []
    rep_data = load_json(rep_path)
    if not isinstance(rep_data, dict) or not isinstance(rep_data.get("frames"), list):
        return []

    import math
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
        if not isinstance(row, list) or len(row) < 6:
            continue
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
    if not frames:
        return []

    def _proj(cpos: List[float], tpos: List[float], p_deg: float, y_deg: float, meta: Dict[str, Any]) -> Optional[Tuple[float, float, float]]:
        rx, ry, rz = tpos[0] - cpos[0], tpos[1] - cpos[1], tpos[2] - cpos[2]
        dsq = rx * rx + ry * ry + rz * rz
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
    misses = [e for e in events if isinstance(e, dict) and e.get("event_kind") == 0]
    out_lines: List[str] = []
    if is_beam:
        out_lines.append("  - 连续光束跟靶会话：逐发事件不记录，权威总命中/总开火请以 session_meta.integrity_check 为准。")
    elif misses:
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
        out_lines.append("  - 三档专属 · 全程 10Hz (每 100ms) 连续预投影靶面轨迹流 (CSV):")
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


def _render_route3_telemetry_section(
    best_fp: str,
    best_data: Dict[str, Any],
    target_w0_ms: Optional[int] = None,
    best_in_tol: bool = True,
    best_anchor_ms: Optional[int] = None,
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
        "## 4b. 3D 靶面空间遥测与生物力学诊断（Route 3: 500Hz Memory + 1000Hz RawInput）",
        "",
    ]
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
    dur_val = meta.get("duration_sec") or 0.0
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

    explicit_tier = (os.environ.get("KOVAAKS_REPLAY_TIER_EXPLICIT") or "").strip().upper()
    exported_tier = (best_data.get("export_replay_tier") or "").strip().upper()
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
    if effective_tier == "L1":
        lines.append("- 回放侧车：已按一档（L1 省流）省略逐发与微回放")
    elif isinstance(embedded_digest, str) and embedded_digest.strip() and (
        effective_tier == "L2" or exported_tier == "L3"
    ):
        lines.append(
            f"- 回放微距摘要（已按 `{effective_tier}` 预投影嵌入，零额外侧车读取开销）："
        )
        for dl in embedded_digest.strip().splitlines():
            lines.append(f"  {dl}" if dl else "")
    elif replay_name:
        rep_path = _resolve_route3_replay_sidecar_path(best_fp, replay_name)
        if rep_path and os.path.isfile(rep_path):
            rep_kb = os.path.getsize(rep_path) / 1024.0
            lines.append(
                f"- 回放侧车：`{replay_name}`（{rep_kb:.1f} KB，125Hz 2D/3D 双模，按 `{effective_tier}` 提取关键微回放）"
            )
            lines.extend(
                _format_route3_replay_digest_lines(
                    rep_path,
                    tier=effective_tier,
                    is_beam=bool(best_data.get("is_beam_tracking_session")),
                )
            )
        else:
            lines.append(f"- 回放侧车：`{replay_name}`（记录存在但同目录文件缺失）")
    else:
        lines.append("- 回放侧车：无（离线回填 / 旧版本会话 / 采集时禁用回放）")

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
            f"- 跟靶同步动力学：速度匹配增益(Gain)={fmt_num(tr.get('velocity_gain_mean'))} · 变向反应延迟={fmt_num(tr.get('reversal_reaction_latency_ms_avg'))}ms · 稳态误差RMSE={fmt_num(tr.get('steady_state_rmse_deg'))}° · 在靶时长占比={fmt_num(tr.get('time_on_target_pct'))}% · 最长不脱靶={_fmt_streak_ms(tr.get('max_on_target_streak_ms'))}",
            f"- 平滑度与稳定性：LDLJ={fmt_num(sm.get('log_dimensionless_jerk_avg'))} · 8-25Hz生理震颤比={fmt_num(sm.get('high_freq_tremor_8_25hz_power_ratio'))}",
            "- 采样说明：连续光束跟靶场景（按住左键持续射击），不适用单发点击反应漏斗与点击前牵拉指标",
        ])
    elif _route3_is_beam_like(best_data):
        lines.extend([
            f"- 平滑度与稳定性：LDLJ={fmt_num(sm.get('log_dimensionless_jerk_avg'))} · 8-25Hz生理震颤比={fmt_num(sm.get('high_freq_tremor_8_25hz_power_ratio'))}",
            f"- 转火停火迟滞：avg_overkill_stop_delay={fmt_num(sw.get('avg_overkill_stop_delay_ms'))}ms",
            "- 采样说明：光束扫掠/转火会话（非单发点击），不适用单发甩枪着陆、四段反应漏斗与点击前牵拉指标",
        ])
    else:
        lines.extend([
            f"- 甩枪着陆分解（共 {fk.get('total_flicks_analyzed', 0)} 次）：一步到位 {fmt_num(lc.get('on_target_initial'))}% / 过冲(Overshoot) {fmt_num(lc.get('overshoot'))}%（均幅 {fmt_num(fk.get('avg_overshoot_magnitude_deg'))}°） / 不足(Undershoot) {fmt_num(lc.get('undershoot'))}%（均幅 {fmt_num(fk.get('avg_undershoot_magnitude_deg'))}°）",
            f"- 四段式反应漏斗：视觉确认(TTFM) {fmt_num(rf.get('ttfm_visual_confirmation_avg'))}ms → 主甩枪 {fmt_num(rf.get('primary_flick_transit_avg'))}ms → 微调确认 {fmt_num(rf.get('micro_correction_avg'))}ms → 扳机延迟 {fmt_num(rf.get('trigger_confirmation_delay_avg'))}ms（总计 {fmt_num(rf.get('total_ttfs_avg'))}ms）",
            f"- 平滑度与点击手部扰动：LDLJ={fmt_num(sm.get('log_dimensionless_jerk_avg'))} · 8-25Hz生理震颤比={fmt_num(sm.get('high_freq_tremor_8_25hz_power_ratio'))} · 点击前12ms牵拉偏移={fmt_num(cd.get('avg_pre_click_12ms_drift_norm'))}R（牵拉诱发空枪 {cd.get('click_tension_induced_misses_count', 0)} 次，主导方向 {cd.get('dominant_pull_direction', 'none')}）",
            f"- 转火效率：路径直度 {fmt_num(sw.get('avg_path_efficiency_ratio'))} · 停火迟滞 {fmt_num(sw.get('avg_overkill_stop_delay_ms'))}ms · 最近邻目标选择最优率 {fmt_num(sw.get('nearest_neighbor_selection_optimality_pct'))}%",
        ])
        if tr.get("applicable"):
            lines.append(
                f"- 跟靶同步动力学：速度匹配增益(Gain)={fmt_num(tr.get('velocity_gain_mean'))} · 变向反应延迟={fmt_num(tr.get('reversal_reaction_latency_ms_avg'))}ms · 稳态误差RMSE={fmt_num(tr.get('steady_state_rmse_deg'))}° · 在靶时长占比={fmt_num(tr.get('time_on_target_pct'))}% · 最长不脱靶={_fmt_streak_ms(tr.get('max_on_target_streak_ms'))}"
            )
    # Task I/J 新增契约：跟枪八方向最弱扇区与 2D 靶面停留密度峰值格
    dir8 = tr.get("directional_8way") if isinstance(tr.get("directional_8way"), dict) else {}
    valid_sectors = [
        (name, stat)
        for name, stat in dir8.items()
        if isinstance(stat, dict) and (stat.get("sample_frames") or 0) >= 20
    ]
    if tr.get("applicable") and valid_sectors:
        weakest = min(
            valid_sectors, key=lambda kv: kv[1].get("time_on_target_pct", 100.0)
        )
        strongest = max(
            valid_sectors, key=lambda kv: kv[1].get("time_on_target_pct", 0.0)
        )

        def _gain_text(stat: Dict[str, Any]) -> str:
            try:
                gain = float(stat.get("velocity_gain_mean") or 0.0)
            except (TypeError, ValueError):
                gain = 0.0
            return f"{gain:.2f}x" if gain > 0.0 else "—"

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
        lines.append("- 局内分段疲劳走势：" + " → ".join(seg_parts))
    # 诚实标注：本局开始时间 ±300s 内没有配对 3D 会话时，上面展示的是
    # 按 mtime 选出的最近参考会话，不得被当成本局数据引用。
    if target_w0_ms and not best_in_tol and best_anchor_ms is not None:
        gap_s = abs(best_anchor_ms - target_w0_ms) / 1000.0
        lines.append(
            f"- 匹配说明：未找到与本局开始时间 ±300s 内配对的 3D 会话，以上为最近参考会话（开始时间差 {gap_s:.0f}s），非本局数据"
        )
    return lines


def _load_route3_telemetry_section_with_key(
    scenario: str, target_w0_ms: Optional[int]
) -> Tuple[Optional[Dict[str, Any]], List[str], Optional[str]]:
    dirs = _route3_session_dirs()
    if not dirs:
        return None, [], None
    files: List[str] = []
    seen_names = set()
    for d in dirs:
        for fp in glob.glob(os.path.join(d, "**", "*.json"), recursive=True):
            fname = os.path.basename(fp)
            if fname.lower() == "manifest.json" or fname.lower().endswith(".replay.json"):
                continue
            norm_k = _route3_session_key(fp, {})
            if norm_k not in seen_names:
                seen_names.add(norm_k)
                files.append(fp)
    if not files:
        return None, [], None

    sc_norm = (scenario or "").strip().lower()
    best_data: Optional[Dict[str, Any]] = None
    best_fp: Optional[str] = None
    best_score = -1e18
    best_in_tol = False
    best_anchor_ms: Optional[int] = None

    for fp in files:
        data = load_json(fp)
        if not isinstance(data, dict) or data.get("schema_version") != "1.0.0":
            continue
        meta = data.get("session_meta") or {}
        r_scen = (meta.get("scenario_name") or "").strip().lower()
        if sc_norm and r_scen and (sc_norm not in r_scen and r_scen not in sc_norm):
            continue
        try:
            mtime_ms = int(os.path.getmtime(fp) * 1000)
        except OSError:
            mtime_ms = 0
        # 优先用会话开始时间戳匹配（新 ISO-8601 与旧毫秒字符串均可解析），
        # 缺失时回退“文件 mtime ≈ 回合结束”，兼容混合历史格式。
        start_ms = _route3_ts_to_epoch_ms(meta.get("timestamp_utc"))
        anchor_ms = start_ms if start_ms is not None else mtime_ms - 60_000
        if target_w0_ms:
            diff_ms = abs(anchor_ms - target_w0_ms)
            if diff_ms <= 300_000:
                score = 1e15 - diff_ms
            else:
                score = float(mtime_ms)
        else:
            diff_ms = None
            score = float(start_ms if start_ms is not None else mtime_ms)
        if score > best_score:
            best_score = score
            best_data = data
            best_fp = fp
            best_in_tol = diff_ms is not None and diff_ms <= 300_000
            best_anchor_ms = anchor_ms

    if not best_data or not best_fp:
        return None, [], None

    lines = _render_route3_telemetry_section(
        best_fp,
        best_data,
        target_w0_ms=target_w0_ms,
        best_in_tol=best_in_tol,
        best_anchor_ms=best_anchor_ms,
    )
    matched_key = _route3_session_key(best_fp, best_data) if (best_in_tol or not target_w0_ms) else None
    return best_data, lines, matched_key


def _load_route3_telemetry_section(
    scenario: str, target_w0_ms: Optional[int]
) -> Tuple[Optional[Dict[str, Any]], List[str]]:
    best_data, lines, _ = _load_route3_telemetry_section_with_key(scenario, target_w0_ms)
    return best_data, lines


def cmd_exported_brief(
    scenario_filter: Optional[str] = None,
    last_n: Optional[int] = None,
    force: bool = False,
    no_mark: bool = False,
) -> int:
    """专门针对 GUI「AI 教练」页面导出的 Route 3 JSON 生成复盘简报并回写已分析状态。"""
    exp_dir = os.path.join(BASE_DIR, "exported_sessions")
    if not os.path.isdir(exp_dir):
        print("暂无 exported_sessions/ 目录，请先在软件左侧「AI 教练」页面导出对局。")
        return 0

    state = read_coach_state()
    analyzed_set = set(state.get("analyzed", {}).keys())

    manifest_path = os.path.join(exp_dir, "manifest.json")
    manifest_allowed_files: Optional[set] = None
    if os.path.isfile(manifest_path):
        mf = load_json(manifest_path)
        if isinstance(mf, dict) and isinstance(mf.get("sessions"), list):
            manifest_allowed_files = set()
            for item in mf["sessions"]:
                if isinstance(item, dict):
                    rel_file = item.get("exported_rel_path") or item.get("file")
                    if rel_file:
                        rel_norm = os.path.normpath(os.path.join(BASE_DIR, str(rel_file)))
                        manifest_allowed_files.add(os.path.normcase(rel_norm))

    candidates: List[Tuple[int, str, str, Dict[str, Any]]] = []
    for fp in glob.glob(os.path.join(exp_dir, "**", "*.json"), recursive=True):
        if os.path.basename(fp).lower() == "manifest.json" or fp.lower().endswith(".replay.json"):
            continue
        if manifest_allowed_files is not None and os.path.normcase(os.path.normpath(fp)) not in manifest_allowed_files:
            continue
        data = load_json(fp)
        if not isinstance(data, dict):
            continue
        meta = data.get("session_meta") or {}
        hm = data.get("accuracy_heatmap") or {}
        ic = meta.get("integrity_check") or {}
        coord = str(hm.get("coordinate_system") or "")
        is_backfill = coord == "backfilled_rawinput_only_no_3d_target_pos"
        has_shot_mismatch = bool(
            (ic.get("perf_file_matched") or (ic.get("official_shots_fired") or 0) > 0)
            and (
                (ic.get("telemetry_shots_fired") or 0) != (ic.get("official_shots_fired") or 0)
                or (ic.get("telemetry_shots_hit") or 0) != (ic.get("official_shots_hit") or 0)
            )
        )
        if not is_backfill and (ic.get("incomplete_frame_data") or has_shot_mismatch):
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
    for _ts, skey, fp, d in candidates:
        meta = d.get("session_meta") or {}
        ic = meta.get("integrity_check") or {}
        os_sum = d.get("overall_summary") or {}
        hm = d.get("accuracy_heatmap") or {}
        fk = d.get("flick_kinetics") or {}
        rf = d.get("reaction_time_funnel_ms") or {}
        tr = d.get("tracking_analysis") or {}
        sm = d.get("smoothness_and_mechanics") or {}
        sw = d.get("target_switching") or {}
        scen = meta.get("scenario_name") or "Unknown"

        sec_lines = [
            f"# {scen} — 已导出 Route 3 遥测复盘简报",
            f"- session_key: `{skey}`  |  时间: `{meta.get('timestamp_utc', '')}`  |  时长: `{fmt_num(meta.get('duration_sec'))}s`",
            f"- 官方成绩: 分数 `{fmt_num(ic.get('official_score'))}` · 命中 `{ic.get('official_shots_hit', 0)}/{ic.get('official_shots_fired', 0)}` ({fmt_num(os_sum.get('accuracy_pct'))}%) · 击杀 `{os_sum.get('kills_total', 0)}`",
            "",
        ]
        r3_sec = _render_route3_telemetry_section(fp, d)
        if r3_sec:
            sec_lines.extend(r3_sec)
        else:
            sec_lines.extend([
                f"- 坐标系: `{hm.get('coordinate_system', '')}`",
                f"- 甩枪样本: `{fk.get('total_flicks_analyzed', 0)}` · 反应总计: `{fmt_num(rf.get('total_ttfs_avg'))}ms` · LDLJ: `{fmt_num(sm.get('log_dimensionless_jerk_avg'))}` · 路径效率: `{fmt_num(sw.get('avg_path_efficiency_ratio'))}`",
            ])
        if tr.get("applicable") and isinstance(tr.get("directional_8way"), dict):
            dir8 = tr["directional_8way"]
            weak = min(
                ((k, v) for k, v in dir8.items() if isinstance(v, dict) and (v.get("sample_frames") or 0) >= 20),
                key=lambda kv: kv[1].get("time_on_target_pct", 100.0),
                default=None,
            )
            if weak:
                sec_lines.append(
                    f"- 跟枪八方向最弱扇区: `{weak[0]}` (在靶率 {fmt_num(weak[1].get('time_on_target_pct'))}%, 增益 {fmt_num(weak[1].get('velocity_gain_mean'))}x, RMSE {fmt_num(weak[1].get('rmse_deg'))}°)"
                )
        briefs.append("\n".join(sec_lines))
        done_keys.append(skey)

    print(("\n\n" + "=" * 72 + "\n\n").join(briefs))
    if not no_mark and done_keys:
        mark_coach_state_analyzed(done_keys, sync_runs=False)
        starts = []
        for _, _, _, data in candidates:
            meta = data.get("session_meta") or {}
            ts = _route3_ts_to_epoch_ms(meta.get("timestamp_utc"))
            if ts and meta.get("scenario_name"):
                starts.append((meta["scenario_name"], ts))
        if starts:
            mark_analyzed_state(run_ts=max(ts for _, ts in starts), route3_starts=starts)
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
                print("✅ 当前没有待复盘的对局。")
        else:
            print("尚未记录已复盘状态。")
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
        "## Route 3 3D 靶面生物力学画像（500Hz 内存遥测自动聚合）",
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
        nums = [float(v) for v in vals if isinstance(v, (int, float))]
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
                if not d.get("is_beam_tracking_session")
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
            trs = [(d.get("tracking_analysis") or {}) for _ts, d in recent]
            sms = [(d.get("smoothness_and_mechanics") or {}) for _ts, d in recent]
            gain = med([t.get("velocity_gain_mean") for t in trs])
            rev_lat = med([t.get("reversal_reaction_latency_ms_avg") for t in trs])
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
    cfg_parts.append("鼠标回报率实测≈125Hz (8ms)")
    lines.append("- " + " · ".join(cfg_parts))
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

    existing = ""
    if os.path.exists(profile_path):
        with open(profile_path, encoding="utf-8") as f:
            existing = f.read()

    start_tag, end_tag = "<!-- AUTO-BASELINES:START -->", "<!-- AUTO-BASELINES:END -->"
    if start_tag in existing and end_tag in existing:
        pre = existing[: existing.index(start_tag)]
        post = existing[existing.index(end_tag) + len(end_tag) :]
        updated = pre + auto_block + post
    else:
        updated = "# 玩家档案与长期基线（跨对话记忆）\n\n" + auto_block + ("\n\n" + existing if existing else "\n")

    # 任务包 D：Route 3 3D 遥测生物力学画像回写（独立 AUTO-ROUTE3 标记，
    # 不覆盖 AUTO-BASELINES 基线表，也不触碰下方手写的“长期稳定特征”段落）。
    route3_block = _build_route3_profile_block(runs)
    r3_start, r3_end = "<!-- AUTO-ROUTE3:START -->", "<!-- AUTO-ROUTE3:END -->"
    if r3_start in updated and r3_end in updated:
        pre = updated[: updated.index(r3_start)]
        post = updated[updated.index(r3_end) + len(r3_end) :]
        updated = pre + route3_block + post
    else:
        anchor = "<!-- AUTO-BASELINES:END -->"
        if anchor in updated:
            i = updated.index(anchor) + len(anchor)
            updated = updated[:i] + "\n\n" + route3_block + updated[i:]
        else:
            updated = updated.rstrip() + "\n\n" + route3_block + "\n"

    # 自动同步由 recorder.py 在后台触发，直接覆盖写有被并发读取到半截文件的风险，
    # 因此先写临时文件再原子替换（Windows 上 os.replace 为原子操作）。
    tmp_path = profile_path + ".tmp"
    with open(tmp_path, "w", encoding="utf-8") as f:
        f.write(updated)
    os.replace(tmp_path, profile_path)
    print(f"已刷新玩家基线记忆: {profile_path}（覆盖 {len(picked)} 个主力场景，含 Route 3 3D 生物力学画像）")
    return 0


def _extract_session_cm_per_360(data: Dict[str, Any]) -> Optional[float]:
    """提取单局纯客观物理 cm/360°（优先配置值，回退实测 Yaw 回归值；跳过中途改灵敏度废局）。"""
    meta = data.get("session_meta") or {}
    sens = meta.get("sensitivity") or {}
    if not isinstance(sens, dict) or sens.get("mid_run_changed"):
        return None
    for key in ("cm_per_360", "empirical_cm_per_360"):
        val = sens.get(key)
        if isinstance(val, (int, float)) and 1.0 < float(val) < 250.0:
            return float(val)
    return None


def _build_sensitivity_bucket_comparison_markdown(
    sessions: List[Tuple[int, Dict[str, Any]]],
    scenario_filter: Optional[str] = None,
) -> str:
    """按物理 cm/360°（±0.35cm 容差）聚合有效 3D 遥测对局，生成严格去偏的纯客观灵敏度对照简报。

    防污染铁律：绝不输出任何预设评分、损失值或本地拟合最优推荐，仅呈现客观测量统计。
    """
    q = (scenario_filter or "").strip().lower()
    valid_runs: List[Tuple[int, float, Dict[str, Any]]] = []
    for ts_ms, data in sessions:
        if not _route3_is_valid_3d(data):
            continue
        meta = data.get("session_meta") or {}
        sc = (meta.get("scenario_name") or "").strip()
        if q and q not in sc.lower():
            continue
        cm = _extract_session_cm_per_360(data)
        if cm is None:
            continue
        valid_runs.append((ts_ms, cm, data))

    if not valid_runs:
        scope_txt = scenario_filter if scenario_filter else "全部有效 3D 场景"
        return (
            f"# 跨灵敏度物理梯度客观对比（{scope_txt}）\n\n"
            "当前范围内暂无携带有效 `cm/360°` 元数据的 3D 遥测对局。\n"
        )

    valid_runs.sort(key=lambda x: x[1])
    groups: List[Tuple[float, List[Tuple[int, float, Dict[str, Any]]]]] = []
    for item in valid_runs:
        cm = item[1]
        if groups and abs(cm - groups[-1][0]) <= 0.35:
            groups[-1][1].append(item)
            new_c = sum(x[1] for x in groups[-1][1]) / len(groups[-1][1])
            groups[-1] = (new_c, groups[-1][1])
        else:
            groups.append((cm, [item]))

    def _med(vals: List[float]) -> Optional[float]:
        return statistics.median(vals) if vals else None

    lines = [
        "# AI 灵敏度生物力学客观对比表（`ac_brief.py --sens-audit`）",
        "",
        "> 严格去偏协议：仅聚合 500Hz 3D 遥测与 1000Hz RawInput 的客观统计（同档位 >= 2 局自动剔除第 1 局冷启动热身），不包含任何本地主观评分或推荐灵敏度。",
        f"- 筛选范围: `{scenario_filter or '全部有效 3D 场景'}` | 有效对局: `{len(valid_runs)}` 局 | 物理档位: `{len(groups)}` 档",
        "",
        "| 物理 cm/360° | 计分(总) | 命中率中位 | 一步到位% | 过冲% | 欠冲% | 微调 ms | 8-25Hz 震颤 | LDLJ 平滑度 | 跟枪 Gain/RMSE/折返 | <3° / 3-18° / >18° 增益 | 实测 R² |",
        "|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---|---:|",
    ]

    for center_cm, grp in groups:
        grp_sorted = sorted(grp, key=lambda x: x[0])
        scored = grp_sorted[1:] if len(grp_sorted) >= 2 else grp_sorted

        accs: List[float] = []
        on_t: List[float] = []
        over: List[float] = []
        under: List[float] = []
        micros: List[float] = []
        tremors: List[float] = []
        ldljs: List[float] = []
        tr_gains: List[float] = []
        tr_rmses: List[float] = []
        tr_revs: List[float] = []
        g_micro: List[float] = []
        g_wrist: List[float] = []
        g_arm: List[float] = []
        r2s: List[float] = []

        for _ts, _cm, d in scored:
            ov = d.get("overall_summary") or {}
            if isinstance(ov.get("accuracy_pct"), (int, float)):
                accs.append(float(ov["accuracy_pct"]))
            fk = d.get("flick_kinetics") or {}
            il = fk.get("initial_landing_classification_pct") or {}
            if isinstance(il.get("on_target_initial"), (int, float)):
                on_t.append(float(il["on_target_initial"]))
            if isinstance(il.get("overshoot"), (int, float)):
                over.append(float(il["overshoot"]))
            if isinstance(il.get("undershoot"), (int, float)):
                under.append(float(il["undershoot"]))
            rtf = d.get("reaction_time_funnel_ms") or {}
            if isinstance(rtf.get("micro_correction_avg"), (int, float)):
                micros.append(float(rtf["micro_correction_avg"]))
            sm = d.get("smoothness_and_mechanics") or {}
            if isinstance(sm.get("high_freq_tremor_8_25hz_power_ratio"), (int, float)):
                tremors.append(float(sm["high_freq_tremor_8_25hz_power_ratio"]))
            if isinstance(sm.get("log_dimensionless_jerk_avg"), (int, float)) and abs(float(sm["log_dimensionless_jerk_avg"])) > 1e-4:
                ldljs.append(float(sm["log_dimensionless_jerk_avg"]))
            tr = d.get("tracking_analysis") or {}
            if tr.get("applicable") and isinstance(tr.get("velocity_gain_mean"), (int, float)) and float(tr["velocity_gain_mean"]) > 0.05:
                tr_gains.append(float(tr["velocity_gain_mean"]))
                if isinstance(tr.get("steady_state_rmse_deg"), (int, float)):
                    tr_rmses.append(float(tr["steady_state_rmse_deg"]))
                if isinstance(tr.get("reversal_reaction_latency_ms_avg"), (int, float)):
                    tr_revs.append(float(tr["reversal_reaction_latency_ms_avg"]))
            if not d.get("is_beam_tracking_session"):
                shot_evs = d.get("shot_events") or []
                if shot_evs:
                    for ev in shot_evs:
                        lr = ev.get("landing_ratio")
                        ang = ev.get("flick_angle_deg")
                        if not isinstance(lr, (int, float)) or not isinstance(ang, (int, float)):
                            continue
                        lr_f = float(lr)
                        ang_f = abs(float(ang))
                        if 0.1 < lr_f <= 3.0:
                            if ang_f < 3.0:
                                g_micro.append(lr_f)
                            elif ang_f <= 18.0:
                                g_wrist.append(lr_f)
                            else:
                                g_arm.append(lr_f)
                else:
                    for cols in _compact_shot_csv_rows(d):
                        if len(cols) < 14:
                            continue
                        try:
                            ang_f = abs(float(cols[6]))
                            lr_f = float(cols[13])
                        except ValueError:
                            continue
                        if 0.1 < lr_f <= 3.0:
                            if ang_f < 3.0:
                                g_micro.append(lr_f)
                            elif ang_f <= 18.0:
                                g_wrist.append(lr_f)
                            else:
                                g_arm.append(lr_f)
            sens = ((d.get("session_meta") or {}).get("sensitivity") or {})
            r2 = sens.get("empirical_yaw_r2")
            if isinstance(r2, (int, float)) and float(r2) > 0.01:
                r2s.append(float(r2))

        def _f(v: Optional[float], fmt: str) -> str:
            return fmt.format(v) if v is not None else "—"

        tr_col = (
            f"{_f(_med(tr_gains), '{:.2f}')} / {_f(_med(tr_rmses), '{:.2f}°')} / {_f(_med(tr_revs), '{:.0f}ms')}"
            if tr_gains
            else "—"
        )
        ang_col = f"{_f(_med(g_micro), '{:.2f}')} / {_f(_med(g_wrist), '{:.2f}')} / {_f(_med(g_arm), '{:.2f}')}"
        lines.append(
            f"| {center_cm:.2f} | {len(scored)} ({len(grp_sorted)}) | {_f(_med(accs), '{:.1f}%')} | "
            f"{_f(_med(on_t), '{:.1f}%')} | {_f(_med(over), '{:.1f}%')} | {_f(_med(under), '{:.1f}%')} | "
            f"{_f(_med(micros), '{:.1f}')} | {_f(_med(tremors), '{:.4f}')} | {_f(_med(ldljs), '{:.2f}')} | "
            f"{tr_col} | {ang_col} | {_f(_med(r2s), '{:.4f}')} |"
        )

    lines.extend([
        "",
        "## AI 教练独立审计提示",
        "1. 优先排查是否存在 8-25Hz 高频震颤升高、手腕(3-18°)与手臂(>18°)增益断层或实测 R² < 0.94 的鼠标加速伪影。",
        "2. 仅依据上述客观物理对照表与玩家握法/鼠标垫档案，独立给出物理 `cm/360°` 甜点区间与下一轮受控实验档位。",
    ])
    return "\n".join(lines) + "\n"


def main() -> int:
    try:
        sys.stdout.reconfigure(encoding="utf-8")
    except Exception:
        pass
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
    if args.archetype and args.list_scenarios is None:
        ap.error("--archetype 需要与 --list-scenarios 一起使用")
    if args.write_playlist is None and (args.item is not None or args.focus is not None):
        ap.error("--focus 与 --item 需要与 --write-playlist 一起使用")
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

    if args.mark_analyzed:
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
        )

    if args.sens_audit:
        sens_md = _build_sensitivity_bucket_comparison_markdown(
            _collect_route3_sessions(),
            scenario_filter=args.scenario,
        )
        if args.out:
            with open(args.out, "w", encoding="utf-8") as f:
                f.write(sens_md)
            print(f"已写入 {args.out}")
        if args.clip:
            try:
                subprocess.run(
                    "clip",
                    input=sens_md.encode("utf-16-le") if os.name == "nt" else sens_md.encode(),
                    shell=False,
                    check=True,
                )
                print("已复制到剪贴板")
            except Exception as e:
                print(f"复制失败: {e}")
        if not args.out and not args.clip:
            print(sens_md)
        return 0

    cache = sources.CacheIndex()
    analyses = sources.index_ac_analyses(cache=cache)
    runs = sources.discover_unified_runs(cache=cache)

    try:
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

            if not args.no_mark:
                w0 = analyses[aid].get("window_start_epoch_ms")
                rk = [matched_run["run_key"]] if matched_run else None
                mark_analyzed_state(run_keys=rk, run_ts=w0, ac_ids=[aid])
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
            if not args.no_mark:
                ac_ids = [r["ac_analysis_id"] for r in targets if r.get("ac_analysis_id")]
                mark_analyzed_state(
                    run_keys=[r["run_key"] for r in targets],
                    run_ts=max(r["window_start_epoch_ms"] for r in targets),
                    ac_ids=ac_ids or None,
                )
                r3_keys = [r["_matched_route3_key"] for r in targets if r.get("_matched_route3_key")]
                if r3_keys:
                    mark_coach_state_analyzed(r3_keys, sync_runs=False)

        if args.out:
            with open(args.out, "w", encoding="utf-8") as f:
                f.write(text)
            print(f"已写入 {args.out}")
        if args.clip:
            try:
                subprocess.run(
                    "clip",
                    input=text.encode("utf-16-le") if os.name == "nt" else text.encode(),
                    shell=False,
                    check=True,
                )
                print("已复制到剪贴板")
            except Exception as e:
                print(f"复制失败: {e}")
        if not args.out and not args.clip:
            print(text)
        return 0
    finally:
        cache.save()


if __name__ == "__main__":
    raise SystemExit(main())
