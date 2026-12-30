#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""KovaaK's .sce scenario physics, weapon, AI dodge, and scoring parser.

Reads plain-text .sce files from KovaaK's local Scenarios & Steam Workshop
directories (stopping at [Map Data] for sub-millisecond parsing).
Pure Python 3.8+ standard library. Read-only.
"""
from __future__ import annotations

import glob
import math
import os
from collections import Counter
from typing import Any, Dict, List, Optional, Tuple

import perf_parser as pp

LOCAL_SCE_DIR = pp.KOVAAK_LOCAL_SCE_DIR
WORKSHOP_SCE_DIR = pp.KOVAAK_WORKSHOP_SCE_DIR

_SCE_INDEX: Optional[Dict[str, str]] = None


def _sf(v: Any, default: float = 0.0) -> float:
    try:
        number = float(v)
    except (TypeError, ValueError, OverflowError):
        return default
    return number if math.isfinite(number) else default


def _si(v: Any, default: int = 0) -> int:
    try:
        return int(round(float(v)))
    except Exception:
        return default


def _normalize_bb_shape(raw: Any, radius: float, height: float) -> str:
    """Normalize KovaaK's `MainBBType` into canonical lowercase shape.

    Returns one of ``"sphere"`` / ``"capsule"`` / ``"box"``.  The editor writes
    `Spherical` / `Cylindrical` / `Cuboid` (older .sce may use `Sphere` /
    `Capsule` / `Box`); unknown values fall back to the radius/height relation,
    matching the telemetry sampler's contract:
    `|half_height - radius| <= max(1.5cm, 6% radius)` means sphere, otherwise capsule.
    """
    token = str(raw or "").strip().lower()
    if token:
        # Spheroid（KovaaK's 的球体/椭球体枚举）也包含 "spher"，必须归入 sphere，
        # 不能落入 H/R 尺寸兜底被误判为 capsule。
        if "spher" in token or "ball" in token:
            return "sphere"
        if "cyl" in token or "cap" in token:
            return "capsule"
        if "cube" in token or "box" in token or "cuboid" in token:
            return "box"
    r = max(0.5, float(radius or 0.0))
    h = max(0.5, float(height or 0.0) * 0.5)
    return "sphere" if abs(h - r) <= max(1.5, r * 0.06) else "capsule"


def index_sce_files(refresh: bool = False) -> Dict[str, str]:
    """Index all .sce scenario files on disk by lowercase scenario name."""
    global _SCE_INDEX
    if _SCE_INDEX is not None and not refresh:
        return _SCE_INDEX

    out: Dict[str, str] = {}
    # Workshop first, then local SaveGames overrides if present
    for root, pattern in ((WORKSHOP_SCE_DIR, os.path.join(WORKSHOP_SCE_DIR, "*", "*.sce")),
                          (LOCAL_SCE_DIR, os.path.join(LOCAL_SCE_DIR, "*.sce"))):
        if not os.path.isdir(root):
            continue
        for p in glob.glob(pattern):
            stem = os.path.splitext(os.path.basename(p))[0].strip().lower()
            if stem:
                out[stem] = p
    _SCE_INDEX = out
    return out


def _describe_scoring(hdr: Dict[str, str]) -> str:
    sp_kill = _sf(hdr.get("ScorePerKill"))
    sp_dmg = _sf(hdr.get("ScorePerDamage"))
    sp_miss = _sf(hdr.get("ScorePerMiss"))
    sp_shot = _sf(hdr.get("ScorePerShot"))
    mult_acc = str(hdr.get("ScoreMultAccuracy", "")).lower() == "true"
    mult_dmg_eff = str(hdr.get("ScoreMultDamageEfficiency", "")).lower() == "true"

    parts = []
    if sp_kill > 0 and sp_dmg <= 0:
        parts.append(f"击杀计分({sp_kill:g}/杀)")
    elif sp_dmg > 0 and sp_kill <= 0:
        parts.append(f"伤害计分({sp_dmg:g}/点)")
    elif sp_kill > 0 and sp_dmg > 0:
        parts.append(f"击杀({sp_kill:g})+伤害({sp_dmg:g})")
    else:
        parts.append("自定义计分")

    if mult_acc:
        parts.append("× 命中率乘数（空枪会稀释总分）")
    elif mult_dmg_eff:
        parts.append("× 伤害效率乘数（空枪会稀释总分）")
    elif sp_miss < 0 or sp_shot < 0:
        parts.append("含空枪扣分惩罚")
    else:
        parts.append("无命中率乘数惩罚")
    return " ".join(parts)


def parse_sce_file(
    path: str,
    weapon_hint: Optional[str] = None,
    bot_hint: Optional[str] = None,
) -> Optional[Dict[str, Any]]:
    """Parse header, bots, characters, dodges, and weapons from a .sce file."""
    if not path or not os.path.exists(path):
        return None

    header: Dict[str, str] = {}
    sections: Dict[str, Dict[str, Dict[str, str]]] = {
        "Bot Profile": {},
        "Character Profile": {},
        "Dodge Profile": {},
        "Weapon Profile": {},
    }
    ordered_weapons: List[Dict[str, str]] = []

    cur_type: Optional[str] = None
    cur_data: Dict[str, str] = {}

    def _flush() -> None:
        if cur_type in sections and cur_data:
            nm = (cur_data.get("Name") or "").strip()
            if nm:
                sections[cur_type][nm] = dict(cur_data)
            if cur_type == "Weapon Profile":
                ordered_weapons.append(dict(cur_data))

    # Decode only the text before [Map Data]. TextIO read-ahead may otherwise
    # reject a valid header because of unrelated binary bytes after the marker.
    with open(path, "rb") as f:
        for raw_line in f:
            try:
                ln = raw_line.decode("utf-8-sig").strip()
            except UnicodeDecodeError:
                return None
            if not ln:
                continue
            if "\x00" in ln or (ln.startswith("[") and not ln.endswith("]")):
                return None
            if ln == "[Map Data]":
                _flush()
                break
            if ln.startswith("[") and ln.endswith("]"):
                _flush()
                cur_type = ln[1:-1]
                cur_data = {}
                continue
            if "=" in ln:
                k, v = ln.split("=", 1)
                k = k.strip()
                v = v.strip()
                if k in ("Timelimit", "Duration", "TimeBetweenShots", "ReloadTime",
                         "MinRespawnDelay", "MaxRespawnDelay", "MainBBRadius", "MainBBHeight",
                         "MaxHealth", "DamagePerShot", "MinLRTimeChange", "MaxLRTimeChange"):
                    if _sf(v, -1.0) < 0:
                        return None
                if cur_type is None:
                    header[k] = v
                else:
                    cur_data[k] = v
        else:
            _flush()

    if not header and not any(sections.values()):
        return None

    # Resolve active AddedBots
    added_raw = [b.strip() for b in header.get("AddedBots", "").split(";") if b.strip()]
    bot_counts = Counter(b[:-4] if b.lower().endswith(".bot") else b for b in added_raw)

    targets: List[Dict[str, Any]] = []
    for bot_name, count in bot_counts.items():
        bprof = sections["Bot Profile"].get(bot_name, {})
        char_name = bprof.get("CharacterProfile") or bot_name
        cprof = sections["Character Profile"].get(char_name, {})
        dodge_names = [d.strip() for d in bprof.get("DodgeProfileNames", "").split(";") if d.strip()]
        dodges = [sections["Dodge Profile"][d] for d in dodge_names if d in sections["Dodge Profile"]]

        lr_mins = [_sf(d.get("MinLRTimeChange")) for d in dodges if _sf(d.get("MaxLRTimeChange")) > 0]
        lr_maxs = [_sf(d.get("MaxLRTimeChange")) for d in dodges if _sf(d.get("MaxLRTimeChange")) > 0]
        dist_mins = [_sf(d.get("MinTargetDistance")) for d in dodges if _sf(d.get("MaxTargetDistance")) > 0]
        dist_maxs = [_sf(d.get("MaxTargetDistance")) for d in dodges if _sf(d.get("MaxTargetDistance")) > 0]
        jump_freqs = [_sf(d.get("JumpFrequency")) for d in dodges if _sf(d.get("JumpFrequency")) > 0]

        radius = _sf(cprof.get("MainBBRadius"))
        height = _sf(cprof.get("MainBBHeight"))
        raw_bb_type = cprof.get("MainBBType") or cprof.get("ProjBBType") or ""

        targets.append({
            "bot_name": bot_name,
            "character_name": char_name,
            "instances": count,
            "radius": radius,
            "height": height,
            # 统一为 sphere / capsule / box 三态，供 AI Coach 简报与回放诊断直接消费
            "collider_shape": _normalize_bb_shape(raw_bb_type, radius, height),
            "raw_bb_type": str(raw_bb_type).strip() or "Default",
            "max_speed": _sf(cprof.get("MaxSpeed")),
            "max_health": _sf(cprof.get("MaxHealth"), 1.0),
            "health_regen": _sf(cprof.get("HealthRegenPerSec")),
            "min_respawn_s": _sf(cprof.get("MinRespawnDelay")),
            "max_respawn_s": _sf(cprof.get("MaxRespawnDelay")),
            "movement_type": cprof.get("MovementType") or "Base",
            "dodge_names": dodge_names,
            "lr_change_s": [min(lr_mins), max(lr_maxs)] if lr_mins and lr_maxs else None,
            "dist_range": [min(dist_mins), max(dist_maxs)] if dist_mins and dist_maxs else None,
            "jump_freq": max(jump_freqs) if jump_freqs else 0.0,
        })

    # Choose primary shootable target (exclude tiny helper bots like Knocker radius<=5 if larger targets exist)
    primary_target: Optional[Dict[str, Any]] = None
    if targets:
        if bot_hint:
            bh = bot_hint.strip().lower()
            for t in targets:
                if t["character_name"].lower() == bh or t["bot_name"].lower() == bh:
                    primary_target = t
                    break
        if primary_target is None:
            real_targets = [t for t in targets if t["radius"] > 5.0] or targets
            primary_target = max(real_targets, key=lambda t: (t["instances"], t["radius"]))

    # Resolve player weapon
    pchar_name = header.get("PlayerProfile") or header.get("PlayerCharacters", "").split(";")[0].strip()
    pchar = sections["Character Profile"].get(pchar_name, {})
    p_weps = [w.strip() for w in pchar.get("WeaponProfileNames", "").split(";") if w.strip()]

    wprof: Optional[Dict[str, str]] = None
    if weapon_hint and weapon_hint in sections["Weapon Profile"]:
        wprof = sections["Weapon Profile"][weapon_hint]
    elif p_weps and p_weps[0] in sections["Weapon Profile"]:
        wprof = sections["Weapon Profile"][p_weps[0]]
    elif ordered_weapons:
        wprof = ordered_weapons[0]

    weapon_info = None
    hits_to_kill = None
    min_ttk_ms = None
    if wprof:
        dmg = _sf(wprof.get("DamagePerShot"), 1.0)
        tbs = _sf(wprof.get("TimeBetweenShots"), 0.1)
        spc = max(1, _si(wprof.get("ShotsPerClick"), 1))
        mag = _si(wprof.get("MagazineMax"), 0)
        weapon_info = {
            "name": wprof.get("Name") or "?",
            "damage_per_shot": dmg,
            "time_between_shots_s": tbs,
            "shots_per_click": spc,
            "magazine_max": mag,
            "reload_time_s": _sf(wprof.get("ReloadTime")),
        }
        if primary_target and dmg > 0 and primary_target["max_health"] > 0:
            ratio = primary_target["max_health"] / dmg
            if not math.isfinite(ratio):
                return None
            hits_to_kill = math.ceil(ratio)
            min_ttk_ms = max(0.0, (hits_to_kill - 1) * tbs * 1000.0)
            if not math.isfinite(min_ttk_ms):
                return None

    return {
        "name": header.get("Name") or os.path.splitext(os.path.basename(path))[0],
        "path": path,
        "timelimit_s": _sf(header.get("Timelimit"), 60.0),
        "scoring_mode": _describe_scoring(header),
        "mult_accuracy": str(header.get("ScoreMultAccuracy", "")).lower() == "true",
        "mult_damage_eff": str(header.get("ScoreMultDamageEfficiency", "")).lower() == "true",
        "targets": targets,
        "primary_target": primary_target,
        "weapon": weapon_info,
        "hits_to_kill": hits_to_kill,
        "min_theoretical_ttk_ms": min_ttk_ms,
    }


def get_scenario_physics(
    scenario_name: str,
    weapon_hint: Optional[str] = None,
    bot_hint: Optional[str] = None,
) -> Optional[Dict[str, Any]]:
    """Look up and parse .sce physics for scenario_name."""
    if not scenario_name:
        return None
    idx = index_sce_files()
    p = idx.get(scenario_name.strip().lower())
    if not p:
        return None
    return parse_sce_file(p, weapon_hint=weapon_hint, bot_hint=bot_hint)


# 中文简称与胶囊英文名称同源，命令行筛选只接受这六种机制。
PHYSICS_ARCHETYPES = {
    "static_micro": ("静态微调", "Static Micro"),
    "static_wide": ("静态大角度甩枪", "Static Wide"),
    "dynamic_clicking": ("动态点射", "Dynamic Click"),
    "target_switching": ("多靶快速转火", "Target Switch"),
    "reactive_tracking": ("高频折返反应跟枪", "Reactive Track"),
    "smooth_tracking": ("平滑稳态跟枪", "Smooth Track"),
}


def infer_physics_archetype(phys: Dict[str, Any]) -> Tuple[str, str]:
    """按主靶、武器射速、击杀耗时与计分机制分类；未覆盖的配置保留在目录中供查看。"""
    target = phys.get("primary_target") or {}
    weapon = phys.get("weapon") or {}
    speed = target.get("max_speed")
    radius = target.get("radius")
    instances = target.get("instances", 0)
    tbs = weapon.get("time_between_shots_s")
    hits = phys.get("hits_to_kill")
    ttk = phys.get("min_theoretical_ttk_ms")
    scoring = phys.get("scoring_mode") or ""
    lr = target.get("lr_change_s")

    # 单靶高频光束武器（≥20 发/秒，如 VT Controlsphere 的 Track Master 100）：
    # 即使因伤害计分把 max_health 设为 1 导致 hits_to_kill==1，本质仍为连续跟枪而非动态点射。
    if target and tbs is not None and 0 < tbs <= 0.05 and instances == 1:
        key = "reactive_tracking" if lr and lr[0] <= 0.45 else "smooth_tracking"
    elif speed is not None and speed <= 1 and hits == 1 and radius is not None:
        # 兼容小数值基准（<=3.8）与 UE4 厘米单位（1wall 6targets small R=60 vs Tile Frenzy R=100）
        key = "static_micro" if (radius <= 3.8 or 10.0 < radius <= 75.0) else "static_wide"
    elif speed is not None and speed > 1 and hits is not None and hits <= 2:
        key = "dynamic_clicking"
    elif (hits is not None and hits >= 2 and ttk is not None and 80 <= ttk <= 750
          and instances >= 2):
        key = "target_switching"
    elif target and ((hits is not None and hits > 8) or scoring.startswith("伤害计分")
                     or target.get("health_regen", 0) > 0 or (hits is None and "击杀" not in scoring)):
        key = "reactive_tracking" if lr and lr[0] <= 0.45 else "smooth_tracking"
    else:
        return "unknown", "未分类"
    return key, PHYSICS_ARCHETYPES[key][0]


def format_physics_tag(phys: Dict[str, Any]) -> str:
    """生成至多 65 字符的物理签名，空间不足时优先保留题型和击杀/折返信息。"""
    key, _ = infer_physics_archetype(phys)
    title = PHYSICS_ARCHETYPES.get(key, ("", "Unclassified"))[1]
    target = phys.get("primary_target") or {}
    shape = target.get("collider_shape", "").title()
    if target.get("radius") is not None:
        shape += f" R={target['radius']:.4g}"
    if target.get("collider_shape") in ("capsule", "box") and target.get("height") is not None:
        shape += f" H={target['height']:.4g}"
    speed = f"Speed={target['max_speed']:.4g}" if target.get("max_speed") is not None else ""
    hits = phys.get("hits_to_kill")
    ttk = phys.get("min_theoretical_ttk_ms")
    lr = target.get("lr_change_s")
    mechanism = ""
    if key in ("reactive_tracking", "smooth_tracking"):
        mechanism = f"LR={lr[0]:.2f}-{lr[-1]:.2f}s" if lr else "Continuous"
    elif hits is not None:
        mechanism = f"{hits}-Hit"
        if key == "target_switching":
            mechanism += f" (TTK {ttk:.4g}ms)"
    parts = [p for p in (title, shape.strip(), speed, mechanism, "AccMult" if phys.get("mult_accuracy") else "") if p]
    tag = " | ".join(parts)
    if len(tag) <= 65:
        return tag
    compact = "|".join(parts)
    if len(compact) <= 65:
        return compact
    # 极端数值仍按完整字段显示，避免截断数字或单位导致误读。
    compact = title
    for part in (mechanism, shape.strip(), speed, "AccMult" if phys.get("mult_accuracy") else ""):
        if part and len(compact) + 1 + len(part) <= 65:
            compact += "|" + part
    return compact


def build_local_scenario_catalog(
    played_counts: Optional[Dict[str, int]] = None, query: str = "",
    archetype: str = "", limit: int = 50,
) -> List[Dict[str, Any]]:
    """按游玩局数与文件名排序，只解析满足查询所需的本机场景。"""
    if limit <= 0:
        return []
    counts: Counter = Counter()
    for name, count in (played_counts or {}).items():
        counts[name.strip().casefold()] += count
    query = query.strip().casefold()
    candidates = []
    for path in index_sce_files(refresh=True).values():
        name = os.path.splitext(os.path.basename(path))[0]
        if query in name.casefold():
            candidates.append((name, path, counts[name.strip().casefold()]))
    candidates.sort(key=lambda entry: (-entry[2], entry[0].casefold(), entry[0]))

    rows = []
    for name, path, played in candidates:
        try:
            phys = parse_sce_file(path)
        except OSError:
            continue  # Workshop 可能在建索引后移除文件。
        if phys is None:
            continue
        key, label = infer_physics_archetype(phys)
        if archetype and key != archetype:
            continue
        target = phys.get("primary_target") or {}
        rows.append({
            "scenario_name": name, "installed_sce": True, "played_runs": played,
            "archetype": key, "archetype_label": label, "physics_tag": format_physics_tag(phys),
            "radius": target.get("radius"), "max_speed": target.get("max_speed"),
            "lr_change_s": target.get("lr_change_s"), "min_ttk_ms": phys.get("min_theoretical_ttk_ms"),
            "mult_accuracy": phys["mult_accuracy"],
        })
        if len(rows) >= limit:
            break
    return rows
