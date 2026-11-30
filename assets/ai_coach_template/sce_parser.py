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
from typing import Any, Dict, List, Optional

import perf_parser as pp

LOCAL_SCE_DIR = pp.KOVAAK_LOCAL_SCE_DIR
WORKSHOP_SCE_DIR = pp.KOVAAK_WORKSHOP_SCE_DIR

_SCE_INDEX: Optional[Dict[str, str]] = None


def _sf(v: Any, default: float = 0.0) -> float:
    try:
        return float(v)
    except Exception:
        return default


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

    with open(path, encoding="utf-8", errors="ignore") as f:
        for raw_line in f:
            ln = raw_line.strip()
            if not ln:
                continue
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
                if cur_type is None:
                    header[k] = v
                else:
                    cur_data[k] = v
        else:
            _flush()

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
            hits_to_kill = int(math.ceil(primary_target["max_health"] / dmg))
            min_ttk_ms = max(0.0, (hits_to_kill - 1) * tbs * 1000.0)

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
