#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""全清单 `.sce` 零游玩批量扫雷 —— 机制分类普查（QA 基建 · `qa/QA_PLAN.md` §4.2 A 套件）。

把本机 / 归档目录中的**全部真实 `.sce`** 批量送入项目自带的场景解析器与机制分类模块：

- 解析器：`assets/ai_coach_template/sce_parser.py::parse_sce_file`（项目真实实现，非复刻）
- 分类器：同文件 `infer_physics_archetype` / `format_physics_tag`（六原型 + unknown）

并额外从原始头部提取**机制原型标记**（静态点击 / 动态点击 / 无敌纯跟枪 / 负回血切换 /
全自动快回血 / 多武器 / 限时 / 一错即死 / 慢放），输出分布报告。

断言（任一失败即非零退出）：
1. 全部真实 `.sce` 解析无异常、无崩溃（`parse_sce_file` 必须返回 dict）；
2. 关键机制参数提取合理（有限、非负、量级合理）；
3. 机制原型必须落在已知集合内；物理签名长度 ≤ 65；
4. 残缺文件（末尾截断）不得抛出未处理异常（对应压测工况 4e）。

红线：全程**只读**游戏目录；截断变异只写系统临时隔离目录（`tempfile.mkdtemp`）并即时清理。

用法：
    py qa/sce_census.py                      # 归档语料 + 本机全量语料
    py qa/sce_census.py --fixtures-only      # 只扫 tests/fixtures/scenarios
    py qa/sce_census.py --no-fuzz            # 跳过截断变异
"""
from __future__ import annotations

import argparse
import json
import math
import os
import shutil
import sys
import tempfile
from collections import Counter, OrderedDict
from typing import Any, Dict, List, Optional, Tuple

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TEMPLATE_DIR = os.path.join(REPO_ROOT, "assets", "ai_coach_template")
FIXTURES_DIR = os.path.join(REPO_ROOT, "tests", "fixtures", "scenarios")

sys.path.insert(0, TEMPLATE_DIR)
import sce_parser as sp  # noqa: E402  （项目真实解析器 + 分类器）

KNOWN_ARCHETYPES = set(sp.PHYSICS_ARCHETYPES.keys()) | {"unknown"}

# 自动武器判定阈值：射击间隔 ≤ 50ms（≥ 20 发/秒）视为全自动 / 光束级射速
AUTO_FIRE_TBS_MAX = 0.05
# 「快回血」判定阈值：每秒回血 ≥ 5 点
FAST_REGEN_MIN = 5.0
# 物理签名长度上限（`format_physics_tag` 契约）
MAX_TAG_LEN = 65


# ---------------------------------------------------------------------------
# 语料收集
# ---------------------------------------------------------------------------

def _steam_libs() -> List[str]:
    libs: List[str] = []
    steam_path = None
    try:
        import winreg  # type: ignore

        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\Valve\Steam") as key:
            steam_path, _ = winreg.QueryValueEx(key, "SteamPath")
    except Exception:
        steam_path = None
    if not steam_path:
        for guess in (r"C:\Program Files (x86)\Steam", r"D:\STEAM", r"D:\Steam", r"C:\Steam"):
            if os.path.isdir(guess):
                steam_path = guess
                break
    if steam_path:
        libs.append(steam_path)
        vdf = os.path.join(steam_path, "steamapps", "libraryfolders.vdf")
        if os.path.isfile(vdf):
            try:
                with open(vdf, encoding="utf-8", errors="ignore") as f:
                    import re

                    for m in re.finditer(r'"path"\s+"([^"]+)"', f.read()):
                        p = m.group(1).replace("\\\\", "\\")
                        if os.path.isdir(p) and p not in libs:
                            libs.append(p)
            except OSError:
                pass
    return libs


def live_sce_files() -> List[str]:
    env = os.environ.get("KOVAAKS_SCE_DIRS")
    roots: List[str] = []
    if env:
        roots = [p.strip() for p in env.split(";") if p.strip() and os.path.isdir(p.strip())]
    else:
        for lib in _steam_libs():
            game = os.path.join(lib, "steamapps", "common", "FPSAimTrainer")
            if not os.path.isdir(game):
                continue
            roots.append(os.path.join(game, "FPSAimTrainer", "Saved", "SaveGames", "Scenarios"))
            roots.append(os.path.join(game, "Scenarios"))
            roots.append(os.path.join(lib, "steamapps", "workshop", "content", "824270"))
    seen = set()
    out: List[str] = []
    for root in roots:
        if not os.path.isdir(root):
            continue
        for dirpath, _d, files in os.walk(root):
            for fn in files:
                if not fn.lower().endswith(".sce"):
                    continue
                p = os.path.join(dirpath, fn)
                key = os.path.abspath(p).lower()
                if key in seen:
                    continue
                seen.add(key)
                out.append(p)
    return sorted(out)


def fixture_sce_files() -> List[str]:
    if not os.path.isdir(FIXTURES_DIR):
        return []
    return sorted(
        os.path.join(FIXTURES_DIR, fn)
        for fn in os.listdir(FIXTURES_DIR)
        if fn.lower().endswith(".sce")
    )


# ---------------------------------------------------------------------------
# 原始头部 / 段扫描（机制标记用，独立于 sce_parser 的最小实现）
# ---------------------------------------------------------------------------

def scan_raw_header(path: str) -> Dict[str, Any]:
    """读取 `[Map Data]` 之前的全部键值与段计数（只读）。"""
    header: Dict[str, str] = {}
    weapon_profiles = 0
    bot_profiles = 0
    char_profiles = 0
    with open(path, encoding="utf-8", errors="ignore") as f:
        for raw in f:
            ln = raw.strip()
            if not ln:
                continue
            if ln == "[Map Data]":
                break
            if ln.startswith("[") and ln.endswith("]"):
                sec = ln[1:-1]
                if sec == "Weapon Profile":
                    weapon_profiles += 1
                elif sec == "Bot Profile":
                    bot_profiles += 1
                elif sec == "Character Profile":
                    char_profiles += 1
                continue
            if "=" in ln:
                k, v = ln.split("=", 1)
                header.setdefault(k.strip(), v.strip())
    return {
        "header": header,
        "weapon_profile_sections": weapon_profiles,
        "bot_profile_sections": bot_profiles,
        "character_profile_sections": char_profiles,
    }


def _finite(v: Any) -> bool:
    try:
        return math.isfinite(float(v))
    except Exception:
        return False


def classify_mechanisms(phys: Dict[str, Any], raw: Dict[str, Any]) -> "OrderedDict[str, bool]":
    hdr = raw["header"]
    arch, _label = sp.infer_physics_archetype(phys)
    targets = phys.get("targets") or []
    weapon = phys.get("weapon") or {}
    tbs = weapon.get("time_between_shots_s")
    regens = [float(t.get("health_regen") or 0.0) for t in targets]
    invincible_bots = str(hdr.get("InvincibleBots", "")).strip().lower() == "true"
    timelimit = phys.get("timelimit_s")
    flags: "OrderedDict[str, bool]" = OrderedDict()
    flags["static_click"] = arch in ("static_micro", "static_wide")
    flags["dynamic_click"] = arch == "dynamic_clicking"
    flags["target_switching"] = arch == "target_switching"
    flags["invincible_tracking"] = invincible_bots and arch in ("reactive_tracking", "smooth_tracking")
    flags["negative_regen"] = any(r < 0 for r in regens)
    flags["auto_fast_regen"] = bool(
        tbs is not None and 0 < float(tbs) <= AUTO_FIRE_TBS_MAX and any(r >= FAST_REGEN_MIN for r in regens)
    )
    flags["multi_weapon"] = raw["weapon_profile_sections"] > 1
    flags["time_limited"] = bool(timelimit is not None and float(timelimit) > 0)
    flags["one_life"] = str(hdr.get("PlayerMaxLives", "0")).strip() in ("1", "1.0")
    try:
        ts = float(hdr.get("Timescale", "1.0"))
    except Exception:
        ts = 1.0
    flags["slowmo"] = abs(ts - 1.0) > 1e-6
    return flags


MECHANISM_LABELS = OrderedDict([
    ("static_click", "静态点击"),
    ("dynamic_click", "动态点击"),
    ("target_switching", "多靶转火"),
    ("invincible_tracking", "无敌纯跟枪"),
    ("negative_regen", "负回血切换"),
    ("auto_fast_regen", "全自动快回血"),
    ("multi_weapon", "多武器"),
    ("time_limited", "限时"),
    ("one_life", "一错即死"),
    ("slowmo", "慢放 / 变速"),
])


# ---------------------------------------------------------------------------
# 单文件解析 + 断言
# ---------------------------------------------------------------------------

def report_path(path: str) -> str:
    """入库报告专用的路径口径。

    临时 worktree（如 `...-QAFIX`）的绝对路径不得写进入库报告：仓库内文件一律相对化，
    仓库外（本机 Steam 语料）只保留可复现的文件名。
    """
    try:
        rel = os.path.relpath(os.path.abspath(path), REPO_ROOT)
    except ValueError:
        return os.path.basename(path)
    if rel.startswith(".."):
        return os.path.basename(path)
    return rel.replace(os.sep, "/")


def analyze_one(path: str, errors: List[str], source: str = "unknown") -> Optional[Dict[str, Any]]:
    name = os.path.basename(path)
    try:
        phys = sp.parse_sce_file(path)
    except Exception as exc:  # 未处理异常即为门禁失败
        errors.append("%s: parse_sce_file 抛出异常 %r" % (name, exc))
        return None
    if phys is None:
        errors.append("%s: parse_sce_file 返回 None（文件不存在或不可读）" % name)
        return None

    try:
        arch, arch_label = sp.infer_physics_archetype(phys)
        tag = sp.format_physics_tag(phys)
    except Exception as exc:
        errors.append("%s: 机制分类抛出异常 %r" % (name, exc))
        return None

    if arch not in KNOWN_ARCHETYPES:
        errors.append("%s: 机制原型 %r 不在已知集合内" % (name, arch))
    if len(tag) > MAX_TAG_LEN:
        errors.append("%s: 物理签名长度 %d 超过上限 %d" % (name, len(tag), MAX_TAG_LEN))
    if not str(phys.get("name") or "").strip():
        errors.append("%s: 场景名为空" % name)

    tl = phys.get("timelimit_s")
    if not _finite(tl) or float(tl) < 0:
        errors.append("%s: Timelimit 非法 %r" % (name, tl))

    targets = phys.get("targets") or []
    for t in targets:
        for field in ("radius", "height", "max_speed", "max_health",
                      "min_respawn_s", "max_respawn_s"):
            v = t.get(field)
            if v is None:
                continue
            if not _finite(v):
                errors.append("%s: 靶标 %s 的 %s 非有限值 %r" % (name, t.get("bot_name"), field, v))
            elif float(v) < 0:
                errors.append("%s: 靶标 %s 的 %s 为负 %r" % (name, t.get("bot_name"), field, v))
        # `health_regen` 允许为负（KovaaK's 的「负回血」机制，如 AntiCentering Valorant 的 Launcher = -2.0），
        # 只要求是有限值；负值由 `negative_regen` 机制标记统计。
        regen = t.get("health_regen")
        if regen is not None and not _finite(regen):
            errors.append("%s: 靶标 %s 的 health_regen 非有限值 %r" % (name, t.get("bot_name"), regen))
        if t.get("instances") is not None and int(t["instances"]) < 0:
            errors.append("%s: 靶标 %s 的 instances 为负" % (name, t.get("bot_name")))
        shape = t.get("collider_shape")
        if shape not in ("sphere", "capsule", "box"):
            errors.append("%s: 靶标 %s 的碰撞体形态非法 %r" % (name, t.get("bot_name"), shape))

    weapon = phys.get("weapon")
    if weapon:
        tbs = weapon.get("time_between_shots_s")
        if not _finite(tbs) or float(tbs) <= 0:
            errors.append("%s: 武器射击间隔非法 %r" % (name, tbs))
        dmg = weapon.get("damage_per_shot")
        if not _finite(dmg) or float(dmg) < 0:
            errors.append("%s: 武器单发伤害非法 %r" % (name, dmg))
        spc = weapon.get("shots_per_click")
        if spc is not None and int(spc) < 1:
            errors.append("%s: 武器 ShotsPerClick 非法 %r" % (name, spc))

    htk = phys.get("hits_to_kill")
    if htk is not None and int(htk) < 1:
        errors.append("%s: hits_to_kill = %r 非法（应 ≥ 1）" % (name, htk))
    mttk = phys.get("min_theoretical_ttk_ms")
    if mttk is not None and (not _finite(mttk) or float(mttk) < 0):
        errors.append("%s: min_theoretical_ttk_ms 非法 %r" % (name, mttk))

    raw = scan_raw_header(path)
    flags = classify_mechanisms(phys, raw)
    return {
        "file": name,
        "source": source,
        "path": report_path(path),
        "scenario_name": phys.get("name"),
        "archetype": arch,
        "archetype_label": arch_label,
        "physics_tag": tag,
        "timelimit_s": tl,
        "targets": len(targets),
        "primary_radius": (phys.get("primary_target") or {}).get("radius"),
        "primary_max_speed": (phys.get("primary_target") or {}).get("max_speed"),
        "primary_health_regen": (phys.get("primary_target") or {}).get("health_regen"),
        "hits_to_kill": htk,
        "min_ttk_ms": mttk,
        "weapon_tbs_s": (weapon or {}).get("time_between_shots_s"),
        "weapon_profile_sections": raw["weapon_profile_sections"],
        "timescale": raw["header"].get("Timescale"),
        "invincible_bots": raw["header"].get("InvincibleBots"),
        "player_max_lives": raw["header"].get("PlayerMaxLives"),
        "mechanisms": {k: bool(v) for k, v in flags.items()},
    }


def fuzz_truncation(files: List[str], errors: List[str]) -> int:
    """把每个真实 `.sce` 截断成若干残缺副本（临时隔离目录），断言解析不抛异常。"""
    tmp = tempfile.mkdtemp(prefix="kovaaks_qa_sce_fuzz_")
    checked = 0
    try:
        for path in files:
            try:
                with open(path, "rb") as f:
                    raw = f.read()
            except OSError as exc:
                errors.append("%s: 无法读取（%s）" % (os.path.basename(path), exc))
                continue
            n = len(raw)
            for cut in (0, 1, n // 4, n // 2, (n * 3) // 4, max(0, n - 1), n):
                target = os.path.join(tmp, "trunc_%d_%s" % (cut, os.path.basename(path)))
                try:
                    with open(target, "wb") as f:
                        f.write(raw[:cut])
                    phys = sp.parse_sce_file(target)
                except Exception as exc:
                    errors.append("%s@%d: 残缺文件解析抛出异常 %r" % (os.path.basename(path), cut, exc))
                    continue
                if phys is not None and not isinstance(phys, dict):
                    errors.append("%s@%d: 残缺文件解析返回非 dict" % (os.path.basename(path), cut))
                checked += 1
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    return checked


# ---------------------------------------------------------------------------
# 报告
# ---------------------------------------------------------------------------

def write_reports(rows: List[Dict[str, Any]], meta: Dict[str, Any], json_out: str, md_out: str) -> None:
    arch_counter = Counter(r["archetype"] for r in rows)
    mech_counter = Counter()
    mech_names: Dict[str, List[str]] = {k: [] for k in MECHANISM_LABELS}
    for r in rows:
        for k, v in r["mechanisms"].items():
            if v:
                mech_counter[k] += 1
                mech_names.setdefault(k, []).append(r["file"])

    payload = {
        "meta": meta,
        "archetype_distribution": dict(arch_counter),
        "mechanism_distribution": {k: mech_counter.get(k, 0) for k in MECHANISM_LABELS},
        "mechanism_scenarios": {k: sorted(v) for k, v in mech_names.items()},
        "rows": rows,
    }
    parent_json = os.path.dirname(json_out)
    if parent_json:
        os.makedirs(parent_json, exist_ok=True)
    with open(json_out, "w", encoding="utf-8") as f:
        json.dump(payload, f, ensure_ascii=False, indent=2)

    lines = [
        "# `.sce` 机制分类普查报告（自动生成）",
        "",
        "> 由 `qa/sce_census.py` 生成（调用项目真实解析器 `assets/ai_coach_template/sce_parser.py`）。",
        "",
        "- 扫描文件数：%d" % meta["files"],
        "- 归档语料：%d / 本机语料：%d" % (meta["fixture_files"], meta["live_files"]),
        "- 截断变异用例：%d" % meta["fuzz_cases"],
        "- 断言失败：%d" % len(meta["errors"]),
        "",
        "## 机制原型分布（六原型 + unknown）",
        "",
        "| 原型 | 中文名 | 数量 |",
        "| :--- | :--- | ---: |",
    ]
    for key in list(sp.PHYSICS_ARCHETYPES.keys()) + ["unknown"]:
        label = sp.PHYSICS_ARCHETYPES.get(key, ("未分类", ""))[0]
        lines.append("| `%s` | %s | %d |" % (key, label, arch_counter.get(key, 0)))

    lines += ["", "## 机制标记分布", "", "| 机制 | 数量 | 覆盖 |", "| :--- | ---: | :--- |"]
    for k, label in MECHANISM_LABELS.items():
        cnt = mech_counter.get(k, 0)
        names = sorted(mech_names.get(k, []))
        sample = "、".join(names[:3]) + ("…" if len(names) > 3 else "")
        lines.append("| %s (`%s`) | %d | %s |" % (label, k, cnt, sample or "**未覆盖**"))

    if meta["errors"]:
        lines += ["", "## 断言失败明细", ""]
        for e in meta["errors"][:200]:
            lines.append("- %s" % e)

    parent_md = os.path.dirname(md_out)
    if parent_md:
        os.makedirs(parent_md, exist_ok=True)
    with open(md_out, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")


def main(argv: Optional[List[str]] = None) -> int:
    ap = argparse.ArgumentParser(description=".sce 机制分类普查")
    ap.add_argument("--fixtures-only", action="store_true", help="只扫归档语料")
    ap.add_argument("--no-fuzz", action="store_true", help="跳过截断变异")
    ap.add_argument("--json-out", default=os.path.join(REPO_ROOT, "qa", "sce_census_report.json"))
    ap.add_argument("--md-out", default=os.path.join(REPO_ROOT, "qa", "sce_census_report.md"))
    args = ap.parse_args(argv)

    fixtures = fixture_sce_files()
    live = [] if args.fixtures_only else live_sce_files()
    files = fixtures + live
    if not files:
        print("[ERROR] 未找到任何 `.sce` 语料（先运行 scripts/sync_playlist_scenarios.py）")
        return 2

    errors: List[str] = []
    rows: List[Dict[str, Any]] = []
    for path in files:
        source = "fixtures" if os.path.abspath(path).lower().startswith(os.path.abspath(FIXTURES_DIR).lower()) else "live"
        row = analyze_one(path, errors, source)
        if row is not None:
            rows.append(row)

    fuzz_cases = 0 if args.no_fuzz else fuzz_truncation(fixtures or files, errors)

    meta = {
        "files": len(files),
        "fixture_files": len(fixtures),
        "live_files": len(live),
        "fuzz_cases": fuzz_cases,
        "errors": errors,
    }
    write_reports(rows, meta, args.json_out, args.md_out)

    arch_counter = Counter(r["archetype"] for r in rows)
    print("[SCE-CENSUS] 文件 %d（归档 %d / 本机 %d），截断变异 %d 例"
          % (len(files), len(fixtures), len(live), fuzz_cases))
    print("[SCE-CENSUS] 原型分布: " + ", ".join("%s=%d" % (k, v) for k, v in sorted(arch_counter.items())))
    mech = Counter()
    for r in rows:
        for k, v in r["mechanisms"].items():
            if v:
                mech[k] += 1
    print("[SCE-CENSUS] 机制分布: " + ", ".join(
        "%s=%d" % (MECHANISM_LABELS[k], mech.get(k, 0)) for k in MECHANISM_LABELS))
    print("[SCE-CENSUS] 报告: %s / %s" % (args.md_out, args.json_out))

    if errors:
        print("[SCE-CENSUS] 断言失败 %d 条（前 20 条）：" % len(errors))
        for e in errors[:20]:
            print("  - %s" % e)
        return 1
    print("[SCE-CENSUS] 全部断言通过：零异常 / 参数合理 / 原型合法 / 残缺文件不崩")
    return 0


if __name__ == "__main__":
    sys.exit(main())
