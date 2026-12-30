"""灵敏度实验：物理档位聚合及客观比较报告。"""
from __future__ import annotations

import math
import statistics
from typing import Any, Dict, List, Optional, Tuple

from route3_evidence import (
    _compact_shot_csv_rows, _reversal_latency, _route3_is_beam_like,
    _route3_is_valid_3d, _tracking_gain, _finite_number,
)

def _extract_session_cm_per_360(data: Dict[str, Any]) -> Optional[float]:
    """提取单局纯客观物理 cm/360°（优先配置值，回退实测 Yaw 回归值；跳过中途改灵敏度废局）。"""
    meta = data.get("session_meta") or {}
    sens = meta.get("sensitivity") or {}
    if not isinstance(sens, dict) or sens.get("mid_run_changed"):
        return None
    for key in ("cm_per_360", "empirical_cm_per_360"):
        val = sens.get(key)
        if _finite_number(val) and 1.0 < val < 250.0:
            return float(val)
    return None


def _landing_gain_medians(data: Dict[str, Any]) -> List[Optional[float]]:
    """与桌面 SensLab 一致：原始 JSON 与紧凑 CSV 均先算单局各角度段的中位数。"""
    events = data.get("shot_events") or []
    if events:
        pairs = ((ev.get("flick_angle_deg"), ev.get("landing_ratio")) for ev in events
                 if isinstance(ev, dict) and _finite_number(ev.get("flick_angle_deg"))
                 and _finite_number(ev.get("landing_ratio")))
    else:
        pairs = ((cols[6], cols[13]) for cols in _compact_shot_csv_rows(data) if len(cols) >= 14)
    bands: List[List[float]] = [[], [], []]
    for angle, ratio in pairs:
        try:
            angle, ratio = abs(float(angle)), float(ratio)
        except (TypeError, ValueError, OverflowError):
            continue
        if 0.1 < ratio <= 3.0 and math.isfinite(angle):
            bands[0 if angle < 3 else 1 if angle <= 18 else 2].append(ratio)
    return [statistics.median(band) if band else None for band in bands]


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
        "> 同档位 ≥ 2 局剔除第 1 局热身；各列只统计适用且有样本的局。分角度着陆增益先取单局中位数，再按局取中位数；不计光束局。",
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
            if _finite_number(ov.get("accuracy_pct")):
                accs.append(float(ov["accuracy_pct"]))
            fk = d.get("flick_kinetics") or {}
            if not _route3_is_beam_like(d):
                if fk.get("total_flicks_analyzed") != 0:
                    il = fk.get("initial_landing_classification_pct") or {}
                    for key, values in (("on_target_initial", on_t), ("overshoot", over), ("undershoot", under)):
                        if _finite_number(il.get(key)):
                            values.append(float(il[key]))
                    micro = (d.get("reaction_time_funnel_ms") or {}).get("micro_correction_avg")
                    if _finite_number(micro) and micro >= 0:
                        micros.append(float(micro))
                for bucket, value in zip((g_micro, g_wrist, g_arm), _landing_gain_medians(d)):
                    if value is not None:
                        bucket.append(value)
            sm = d.get("smoothness_and_mechanics") or {}
            if _finite_number(sm.get("high_freq_tremor_8_25hz_power_ratio")):
                tremors.append(float(sm["high_freq_tremor_8_25hz_power_ratio"]))
            if _finite_number(sm.get("log_dimensionless_jerk_avg")) and abs(sm["log_dimensionless_jerk_avg"]) > 1e-4:
                ldljs.append(float(sm["log_dimensionless_jerk_avg"]))
            tr = d.get("tracking_analysis") or {}
            gain = _tracking_gain(tr)
            if gain is not None:
                tr_gains.append(gain)
            if tr.get("applicable") is True and _finite_number(tr.get("steady_state_rmse_deg")):
                tr_rmses.append(float(tr["steady_state_rmse_deg"]))
            rev = _reversal_latency(tr)
            if rev is not None:
                tr_revs.append(rev)
            sens = ((d.get("session_meta") or {}).get("sensitivity") or {})
            r2 = sens.get("empirical_yaw_r2")
            if _finite_number(r2) and r2 > 0.01:
                r2s.append(float(r2))

        def _f(v: Optional[float], fmt: str) -> str:
            return fmt.format(v) if v is not None else "—"

        tr_col = (
            f"{_f(_med(tr_gains), '{:.2f}')} / {_f(_med(tr_rmses), '{:.2f}°')} / {_f(_med(tr_revs), '{:.0f}ms')}"
            if tr_gains or tr_rmses or tr_revs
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
