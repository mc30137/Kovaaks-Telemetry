"""Route 3 证据分类、客观数值与空间观察规则（不访问文件系统）。"""
from __future__ import annotations

import math
import sys
from typing import Any, Callable, Dict, List, Optional, Tuple


def _finite_number(value: Any) -> bool:
    return type(value) in (int, float) and -sys.float_info.max <= value <= sys.float_info.max


def _route3_report_shape(data: Any) -> bool:
    """旧报告可以缺少可选段，但损坏的计数或容器不能当成缺失证据。"""
    if not isinstance(data, dict) or not isinstance(data.get("session_meta"), dict):
        return False
    meta = data["session_meta"]
    if any(not isinstance(meta.get(key, ""), str) for key in ("scenario_name", "scenario_hash")):
        return False
    if "duration_sec" in meta and (not _finite_number(meta["duration_sec"]) or meta["duration_sec"] < 0):
        return False
    ic = meta.get("integrity_check", {})
    if not isinstance(ic, dict):
        return False
    for key in ("perf_file_matched", "incomplete_frame_data", "pause_detected"):
        if key in ic and type(ic[key]) is not bool:
            return False
    if "official_score" in ic and ic["official_score"] is not None and not _finite_number(ic["official_score"]):
        return False
    for key in ("telemetry_shots_fired", "telemetry_shots_hit", "official_shots_fired", "official_shots_hit",
                "opening_baseline_compensated_fired", "opening_baseline_compensated_hit"):
        if key in ic and (type(ic[key]) is not int or not 0 <= ic[key] <= 0xFFFFFFFF):
            return False
    for parent, keys in (
        (data, ("overall_summary", "accuracy_heatmap", "tracking_analysis", "flick_kinetics",
                "reaction_time_funnel_ms", "smoothness_and_mechanics", "target_switching")),
        (meta, ("sensitivity",)),
        (data.get("accuracy_heatmap") or {}, ("hit_centroid", "miss_centroid", "radial_zone_pct",
                                             "quadrant_distribution_pct", "spread_std")),
        (data.get("smoothness_and_mechanics") or {}, ("click_disturbance",)),
        (data.get("flick_kinetics") or {}, ("initial_landing_classification_pct",)),
    ):
        if any(parent.get(k) is not None and not isinstance(parent[k], dict) for k in keys):
            return False
    tracking = data.get("tracking_analysis") or {}
    if "applicable" in tracking and type(tracking["applicable"]) is not bool:
        return False
    hm = data.get("accuracy_heatmap") or {}
    for key in ("quadrant_distribution_pct", "radial_zone_pct"):
        if any(not _finite_number(v) for v in (hm.get(key) or {}).values()):
            return False
    disturbance = (data.get("smoothness_and_mechanics") or {}).get("click_disturbance") or {}
    pulls = disturbance.get("click_tension_induced_misses_count", 0)
    if type(pulls) is not int or pulls < 0 or not isinstance(disturbance.get("dominant_pull_direction", ""), str):
        return False
    for key in ("hit_centroid", "miss_centroid"):
        center = hm.get(key) or {}
        if any(center.get(axis) is not None and not _finite_number(center[axis]) for axis in ("u", "v")):
            return False
    for key in ("shot_events", "intra_run_fatigue_segments"):
        rows = data.get(key)
        if rows is not None and (not isinstance(rows, list) or any(not isinstance(row, dict) for row in rows)):
            return False
    return True


def fmt_num(v: Any, unit: str = "") -> str:
    if v is None or isinstance(v, bool) or (isinstance(v, float) and not math.isfinite(v)):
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


def _route3_results_header(ic: Dict[str, Any], summary: Dict[str, Any]) -> str:
    """命中分子、分母和百分比必须取自同一来源。没有官方记录时其零占位不是真值。"""
    hit_label = "命中 —（缺少计数）"
    for prefix, source in (("official", "官方"), ("telemetry", "遥测")):
        hits, fired = (ic.get(prefix + "_shots_" + key) for key in ("hit", "fired"))
        if not all(type(n) is int and 0 <= n <= 0xFFFFFFFF for n in (hits, fired)):
            continue
        if fired:
            percent = f"{100 * hits / fired:.2f}".rstrip("0").rstrip(".")
            hit_label = f"{source}命中 `{hits}/{fired}` ({percent}%)"
            break
        if hits == 0 and (prefix == "telemetry" or ic.get("perf_file_matched") is True):
            hit_label = f"{source}命中 `0/0`（无开火）"
            if prefix == "official":
                break
    score = ic.get("official_score")
    if ic.get("perf_file_matched") is False and not ic.get("official_shots_fired") and score == 0:
        score = None
    return f"- 官方分数 `{fmt_num(score)}` · {hit_label} · 击杀 `{fmt_num(summary.get('kills_total'))}`"


def _fmt_streak_ms(v: Any) -> str:
    """把 `max_on_target_streak_ms`（毫秒）渲染为秒；缺失/0 时返回 `—`。

    旧存档（v1.2.2 及更早）该字段恒为 0，简报里必须显式区分「无样本」与「0 秒锁靶」，
    避免把历史存档直接读成退步。
    """
    if not _finite_number(v):
        return "—"
    if v <= 0:
        return "—"
    return f"{v / 1000.0:.2f}s"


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


def _route3_unverified_window(ic: Dict[str, Any]) -> bool:
    """暂停或无法核验时长的局不是连续完整动作证据。"""
    pauses = ic.get("official_pauses")
    pause_unknown = pauses is not None and (not isinstance(pauses,(list,tuple)) or
        len(pauses)!=2 or type(pauses[0]) is not int or type(pauses[1]) not in (int,float) or
        pauses[0]!=0 or pauses[1]!=0)
    duration = ic.get("duration_unverified")
    return bool(ic.get("pause_detected") or duration is not None and duration is not False or pause_unknown)


def _route3_integrity_conflict(ic: Dict[str, Any]) -> bool:
    """逐发对账失败或采集不完整时不纳入教练分析。"""
    if ic.get("incomplete_frame_data") or _route3_unverified_window(ic):
        return True
    if not (ic.get("perf_file_matched") or ic.get("official_shots_fired")):
        return False
    return any((ic.get("telemetry_shots_" + field) or 0) != (ic.get("official_shots_" + field) or 0)
               for field in ("fired", "hit"))


def _route3_is_valid_3d(data: Dict[str, Any]) -> bool:
    """判定 Route 3 会话是否具备有效 3D 靶面落点数据。

    排除：RawInput 回填坐标系、零射击会话、--capture-live 合成标记、
    以及坐标系被误标但落点全零的防御情形。
    """
    if not _route3_report_shape(data) or data.get("schema_version") != "1.0.0":
        return False
    meta = data.get("session_meta") or {}
    hm = data.get("accuracy_heatmap") or {}
    if (hm.get("coordinate_system") or "") not in ROUTE3_VALID_3D_COORDS:
        return False
    ic = meta.get("integrity_check") or {}
    if _route3_integrity_conflict(ic):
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
    """光束转火没有持续跟靶段，不能仅凭光束标记解读同步动力学。"""
    return _route3_is_beam_like(data) and bool((data.get("tracking_analysis") or {}).get("applicable"))


# ---------------------------------------------------------------------------
# 第 4 节 3D 空间证据规则阈值（尚未经过正式校准，只用于生成“值得做一次受控实验”的假设）。
# 阈值口径经一轮独立审校后调整（详见 docs 交接说明）：
# - 偏心象限：遥测开火数 >= 80 发；象限占比需同时越过 10pp 判定阈值与 独立样本近似的参考噪声下界
#   （n 发时噪声约 196*sqrt(0.1875/n) pp，n=80 已接近 9.5pp，故小样本不会被 10pp 误判）；
#   若命中质心几乎居中（< 0.05R）却出现单象限堆量，提高到 12pp 才算偏置，避免自相矛盾。
# - 点击前牵拉：静态点击用「或」（漂移 >= 0.10R 或 诱发空枪 >= 3）；
#   动态点射/行进开火改用「且」（幅度 + 诱发空枪 + 存在单一主导方向），剥离合法行进位移；
#   光束武器的 tick 不是真实点击，直接跳过。
# - 跟靶速度增益：0.90~1.12 视为均值匹配，另用 p25/p75 四分位描述波动。
# ---------------------------------------------------------------------------
ROUTE3_QUAD_MIN_SHOTS = 80
ROUTE3_QUAD_GAP_PCT = 10.0
ROUTE3_QUAD_GAP_PCT_CENTERED = 12.0  # 命中质心 < 0.05R 时的象限堆量阈值
ROUTE3_CENTROID_BIAS_R = 0.15
ROUTE3_MISS_CLUE_MIN = 8             # 擦边脱靶质心提示所需最少脱靶发数
ROUTE3_PULL_FLAG_R = 0.10
ROUTE3_PULL_FLAG_COUNT = 3
ROUTE3_PULL_STABLE_R = 0.05
ROUTE3_DYNAMIC_SPREAD_STD = 0.65     # 落点横向/纵向标准差 >= 0.65 视为动态点射（实测：静态甩枪 ≤0.57，动态点射 ≥0.78）
ROUTE3_DYNAMIC_NAME_HINTS = ("pasu", "bounce", "popcorn", "floating", "arc")
ROUTE3_GAIN_LOW = 0.90
ROUTE3_GAIN_HIGH = 1.12
ROUTE3_GAIN_P25_DROP = 0.65          # 速度比下四分位参考线
ROUTE3_GAIN_P75_SURGE = 1.25         # 速度比上四分位参考线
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
    if not (_finite_number(p25) and _finite_number(p75)):
        return None, None, None
    return float(p25), float(p75), float(p75) - float(p25)



def _tracking_gain(tr: Dict[str, Any]) -> Optional[float]:
    """跟靶适用不代表有速度样本。旧报告缺四分位时保留非零值。"""
    gain = tr.get("velocity_gain_mean")
    if tr.get("applicable") is not True or not _finite_number(gain):
        return None
    return gain if gain != 0 or _route3_gain_quartiles(tr)[0] is not None else None


def _reversal_latency(tr: Dict[str, Any]) -> Optional[float]:
    ms = tr.get("reversal_reaction_latency_ms_avg")
    return ms if tr.get("applicable") is True and _finite_number(ms) and ms > 0 else None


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
    """显式标记优先；仅旧文件按批采样或密集 tick 推断，不用总发数猜题型。"""
    if not isinstance(data, dict):
        return False
    marker = data.get("is_beam_tracking_session")
    if isinstance(marker, bool):
        return marker
    ic = (data.get("session_meta") or {}).get("integrity_check") or {}
    events = data.get("shot_events") or []
    count = len(events) if events else len(_compact_shot_csv_rows(data))
    if ((data.get("tracking_analysis") or {}).get("applicable") and count > 100
            and (ic.get("official_shots_fired") or 0) > 2 * count):
        return True
    ttfs = (data.get("reaction_time_funnel_ms") or {}).get("total_ttfs_avg")
    if not count and data.get("export_replay_tier") == "L1":
        count = ic.get("telemetry_shots_fired") or 0
    return count >= 300 and isinstance(ttfs, (int, float)) and 0 < ttfs < 35


def _route3_spatial_obs(data: Dict[str, Any], peer_stats: Callable[[Dict[str, Any]], Dict[str, Any]]) -> List[Dict[str, Any]]:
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
    - 象限：占比需同时越过 10pp 判定阈值与 独立样本近似的参考噪声下界；命中质心极居中
      （< 0.05R）时阈值抬到 12pp，避免“质心在中心却单象限堆量”的自相矛盾；
    - 擦边脱靶质心只作为规则 1 的尾部括注线索，不参与主触发（脱靶里混有换靶/瞬移伪影）；
    - 牵拉：静态点击用「或」，动态点射/行进开火用「且」（幅度 + 诱发空枪 + 单一主导方向）；
    - 增益：均值区间之外再看 p25/p75 四分位，描述速度比分散程度。
    """
    if not _route3_report_shape(data) or data.get("schema_version") != "1.0.0":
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

    if _route3_unverified_window(ic):
        return [{"severity": "info", "meaning": "本局暂停或时长无法核验，不能作为连续完整动作证据",
                 "signal": "pause/duration integrity", "refs": ["session_meta.integrity_check"]}]
    valid_3d = _route3_is_valid_3d(data)
    shots = ic.get("telemetry_shots_fired") or 0
    hits = ic.get("telemetry_shots_hit") or 0
    # 光束/点射跟靶：“点击”其实是光束 tick，牵拉指标无物理意义；
    # 判定函数与长期画像共用，避免同一局在两处被归到不同题型。
    beam_like = _route3_is_beam_like(data)
    obs: List[Dict[str, Any]] = []
    # 同场景参照只统计有效 3D 会话，回填局自身不参与，避免占位 0.0 污染中位数。
    peer = peer_stats(data) if valid_3d else {"count": 0}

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
        bias_r = math.hypot(hu or 0.0, hv or 0.0)
        gap = dom_pct - 25.0
        # 独立样本近似的参考噪声下界：n 发时象限占比的标准误约 sqrt(0.1875/n)，乘 1.96 得 pp。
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
        miss_r = math.hypot(mu or 0.0, mv or 0.0)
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
                quiet_txt = f"独立样本近似噪声 ±{fmt_num(noise_pp)}pp 内"
            else:
                quiet_txt = f"虽超出独立样本近似噪声 ±{fmt_num(noise_pp)}pp，但未达判定阈值 {fmt_num(gap_thr)}pp"
            obs.append({
                "severity": "info",
                "meaning": (
                    f"3D 偏心象限：命中质心 r={fmt_num(bias_r)}R（<{fmt_num(ROUTE3_CENTROID_BIAS_R)}R），"
                    f"主导{dom_cn} {fmt_num(dom_pct)}%（+{fmt_num(gap)}pp，{quiet_txt}）"
                    f"{peer_head}，未越过本局启发式门槛，不判定固定偏置{miss_clue}"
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
                        f"点击前牵拉：移动中开火下仍有 {fmt_num(drift)}R 漂移与 {pulls} 发伴随偏移的标记脱靶，"
                        f"且方向单一（{pdir}）{peer_drift}；移动位移是合法基线，方向集中是值得验证的动作线索，不证明肌肉发力，"
                        "可做一次“停稳再扣”对照"
                    )
                else:
                    meaning = (
                        f"点击前牵拉：扣扳机前 12ms 准星漂移 {fmt_num(drift)}R，伴随偏移的标记脱靶 {pulls} 发，"
                        f"主导方向 {pdir}{peer_drift}；若真实存在手部预压/回带，"
                        "可以用放松手腕、确认后点击的对照局验证；现有记录不建立因果"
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
                    "meaning": f"点击前牵拉仅 {fmt_num(drift)}R 且无相关标记脱靶（本局未触发此线索）",
                    "signal": f"drift={fmt_num(drift)}R, induced_misses=0",
                    "refs": ["smoothness_and_mechanics.click_disturbance.avg_pre_click_12ms_drift_norm"],
                })
            elif dynamic_like:
                obs.append({
                    "severity": "info",
                    "meaning": (
                        f"点击前牵拉：移动中开火天然位移 {fmt_num(drift)}R、标记脱靶 {pulls} 发、方向 {pdir}，"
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
                        f"{fmt_num(ROUTE3_PULL_FLAG_R)}R 灰色带（标记脱靶 {pulls}/阈值 "
                        f"{ROUTE3_PULL_FLAG_COUNT} 发），暂不列为问题，仅作跨局留观"
                    ),
                    "signal": f"drift={fmt_num(drift)}R, induced_misses={pulls}, dominant_dir={pdir}",
                    "refs": ["smoothness_and_mechanics.click_disturbance.avg_pre_click_12ms_drift_norm"],
                })

    # 速度增益是同向角速度投影比，不能从其大小推出相位、过冲或目标换向时间。
    gain = _tracking_gain(tr)
    if gain is not None:
        p25, p75, iqr = _route3_gain_quartiles(tr)
        level = "偏低" if gain < ROUTE3_GAIN_LOW else "偏高" if gain > ROUTE3_GAIN_HIGH else "在参考区间内"
        meaning = f"跟靶速度增益：均值 {fmt_num(gain)} {level}"
        if peer.get("gain") is not None:
            meaning += f"，同场景中位 {fmt_num(peer['gain'])}"
        if iqr is not None:
            meaning += f"，四分位 {fmt_num(p25)}~{fmt_num(p75)}（IQR {fmt_num(iqr)}）"
            if iqr >= ROUTE3_GAIN_IQR_WIDE or p25 < ROUTE3_GAIN_P25_DROP or p75 > ROUTE3_GAIN_P75_SURGE:
                meaning += "，速度比波动较大"
        obs.append({
            "severity": "info",
            "meaning": meaning + "；速度比不能单独判断准星落后或超前",
            "signal": f"velocity_gain_mean={fmt_num(gain)}, iqr={fmt_num(iqr)}",
            "refs": ["tracking_analysis.velocity_gain_mean", "tracking_analysis.velocity_gain_p25_p75"],
        })
    return obs
