#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Parsers for KovaaK's Stats.csv, Performance.perf (protobuf), ACRI trace,
RefleK's .refleks (RFLK v2 + zstd), and AI Coach native .krun.gz files.
Pure Python 3.8+ standard library.
"""
from __future__ import annotations

import gzip
import json
import os
import re
import shutil
import statistics
import struct
import subprocess
import tempfile
from datetime import datetime, timedelta, timezone
from typing import Any, Dict, List, Optional, Tuple

CST = timezone(timedelta(hours=8))


def _parse_steam_library_paths(vdf_path: str) -> List[str]:
    """Parse Steam's libraryfolders.vdf and return library root paths."""
    paths: List[str] = []
    try:
        with open(vdf_path, encoding="utf-8", errors="ignore") as f:
            txt = f.read()
        for m in re.finditer(r'"path"\s+"([^"]+)"', txt, re.IGNORECASE):
            raw = m.group(1).replace("\\\\", "\\").strip()
            if raw and os.path.isdir(raw):
                paths.append(raw)
    except OSError:
        pass
    return paths


def _read_settings_kovaaks_game_dir() -> str:
    """Read persisted `kovaaks_game_dir` from `telemetry_settings.json` near the workspace."""
    here = os.path.dirname(os.path.abspath(__file__))
    candidates = [
        os.path.join(os.path.dirname(here), "telemetry_settings.json"),
        os.path.join(os.path.dirname(os.path.dirname(here)), "telemetry_settings.json"),
    ]
    for cfg_path in candidates:
        if not os.path.isfile(cfg_path):
            continue
        try:
            with open(cfg_path, encoding="utf-8", errors="ignore") as f:
                data = json.load(f)
            if isinstance(data, dict):
                val = str(data.get("kovaaks_game_dir") or "").strip()
                if val:
                    return val
        except (OSError, ValueError):
            continue
    return ""


def _query_steam_roots_winreg() -> List[str]:
    """Query Windows registry via stdlib `winreg` for custom Steam installation paths."""
    roots: List[str] = []
    if os.name != "nt":
        return roots
    try:
        import winreg
    except ImportError:
        return roots

    queries = (
        (winreg.HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath"),
        (winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath"),
    )
    for hive, subkey, value_name in queries:
        try:
            with winreg.OpenKey(hive, subkey) as key:
                val, _ = winreg.QueryValueEx(key, value_name)
                raw = str(val).strip().replace("/", "\\")
                if raw and os.path.isdir(raw) and raw not in roots:
                    roots.append(raw)
        except OSError:
            continue
    return roots


def _resolve_kovaaks_from_roots(
    cand_game_roots: List[str],
    steam_libs: List[str],
) -> Optional[Tuple[str, str, str, str]]:
    for root in cand_game_roots:
        stats_p = os.path.join(root, "stats")
        perf_p = os.path.join(root, "performances")
        if os.path.isdir(stats_p) or os.path.isdir(perf_p):
            local_sce = os.path.join(root, "Saved", "SaveGames", "Scenarios")
            steamapps_dir = os.path.dirname(os.path.dirname(os.path.dirname(root)))
            workshop_sce = os.path.join(steamapps_dir, "workshop", "content", "824270")
            if not os.path.isdir(workshop_sce):
                for lib in steam_libs:
                    w = os.path.join(lib, "steamapps", "workshop", "content", "824270")
                    if os.path.isdir(w):
                        workshop_sce = w
                        break
            return stats_p, perf_p, local_sce, workshop_sce
    return None


def detect_kovaaks_paths() -> Tuple[str, str, str, str]:
    """Auto-detect KovaaK's (stats, performances, local scenarios, workshop scenarios).

    Priority:
      1. Environment variable KOVAAKS_GAME_DIR (supports either FPSAimTrainer root
         or its nested FPSAimTrainer subfolder)
      2. Persisted `kovaaks_game_dir` in `telemetry_settings.json`
      3. Windows registry Steam paths (`winreg`) + steamapps/libraryfolders.vdf (early return)
      4. Steam roots across Windows drive letters + steamapps/libraryfolders.vdf
      5. Standard Steam default path under C:\\Program Files (x86)\\Steam
    """
    cand_game_roots: List[str] = []
    for explicit in (
        (os.environ.get("KOVAAKS_GAME_DIR") or "").strip(),
        _read_settings_kovaaks_game_dir(),
    ):
        if explicit:
            cand_game_roots.append(explicit)
            cand_game_roots.append(os.path.join(explicit, "FPSAimTrainer"))

    steam_libs: List[str] = []

    def _add_steam_root(sr: str) -> None:
        if not os.path.isdir(sr):
            return
        if sr not in steam_libs:
            steam_libs.append(sr)
        vdf = os.path.join(sr, "steamapps", "libraryfolders.vdf")
        if os.path.isfile(vdf):
            for lib in _parse_steam_library_paths(vdf):
                if lib not in steam_libs:
                    steam_libs.append(lib)

    for reg_root in _query_steam_roots_winreg():
        _add_steam_root(reg_root)
    for lib in steam_libs:
        cand_game_roots.append(os.path.join(lib, "steamapps", "common", "FPSAimTrainer", "FPSAimTrainer"))
        cand_game_roots.append(os.path.join(lib, "common", "FPSAimTrainer", "FPSAimTrainer"))

    hit = _resolve_kovaaks_from_roots(cand_game_roots, steam_libs)
    if hit is not None:
        return hit

    for drv in "CDEFGHIJKLMNOPQRSTUVWXYZ":
        if not os.path.exists(f"{drv}:\\"):
            continue
        for sub in (
            r"Program Files (x86)\Steam",
            r"Program Files\Steam",
            "Steam",
            "STEAM",
            r"Games\Steam",
            "SteamLibrary",
        ):
            _add_steam_root(os.path.join(f"{drv}:\\", sub))

    drive_cands: List[str] = []
    for lib in steam_libs:
        drive_cands.append(os.path.join(lib, "steamapps", "common", "FPSAimTrainer", "FPSAimTrainer"))
        drive_cands.append(os.path.join(lib, "common", "FPSAimTrainer", "FPSAimTrainer"))

    hit = _resolve_kovaaks_from_roots(drive_cands, steam_libs)
    if hit is not None:
        return hit

    fallback = r"C:\Program Files (x86)\Steam\steamapps\common\FPSAimTrainer\FPSAimTrainer"
    return (
        os.path.join(fallback, "stats"),
        os.path.join(fallback, "performances"),
        os.path.join(fallback, "Saved", "SaveGames", "Scenarios"),
        r"C:\Program Files (x86)\Steam\steamapps\workshop\content\824270",
    )


DEFAULT_BZ_EXE = shutil.which("bz") or shutil.which("zstd") or ""
KOVAAK_STATS_DIR, KOVAAK_PERF_DIR, KOVAAK_LOCAL_SCE_DIR, KOVAAK_WORKSHOP_SCE_DIR = detect_kovaaks_paths()

_FN_TS_RE = re.compile(r"-\s*Challenge\s*-\s*(\d{4})\.(\d{2})\.(\d{2})-(\d{2})\.(\d{2})\.(\d{2})")
_TOD_RE = re.compile(r"^(\d{1,2}):(\d{2}):(\d{2})(?:\.(\d+))?$")


def parse_tod_ms(ts_str: str) -> Optional[int]:
    """Convert 'HH:MM:SS.mmm' to milliseconds since midnight."""
    m = _TOD_RE.match((ts_str or "").strip())
    if not m:
        return None
    hh, mm, ss = int(m.group(1)), int(m.group(2)), int(m.group(3))
    frac = m.group(4) or "0"
    ms = int((frac + "000")[:3])
    return ((hh * 3600 + mm * 60 + ss) * 1000) + ms


def _safe_float(v: Any, default: Optional[float] = None) -> Optional[float]:
    try:
        s = str(v).strip()
        if s.endswith("s"):
            s = s[:-1]
        if not s:
            return default
        return float(s)
    except (TypeError, ValueError, OverflowError):
        return default


def _safe_int(v: Any, default: Optional[int] = None) -> Optional[int]:
    f = _safe_float(v)
    if f is None:
        return default
    try:
        return int(round(f))
    except (TypeError, ValueError, OverflowError):
        return default


def compute_window_start_ms(csv_path: str, summary: Dict[str, str], perf: Optional[Dict[str, Any]] = None) -> Optional[int]:
    """Compute exact challenge start epoch ms from Stats.csv filename + Challenge Start."""
    base = os.path.basename(csv_path)
    m = _FN_TS_RE.search(base)
    cs_str = summary.get("Challenge Start")
    if m:
        yr, mo, dy, hh, mm, ss = (int(x) for x in m.groups())
        file_dt = datetime(yr, mo, dy, hh, mm, ss, tzinfo=CST)
        if cs_str:
            tod = parse_tod_ms(cs_str)
            if tod is not None:
                cs_sec = tod // 1000
                cs_ms = tod % 1000
                start_dt = datetime(
                    yr, mo, dy,
                    cs_sec // 3600, (cs_sec % 3600) // 60, cs_sec % 60,
                    cs_ms * 1000, tzinfo=CST,
                )
                # Handle midnight rollover: Challenge Start late at night vs file saved after midnight
                if (start_dt - file_dt).total_seconds() > 3600:
                    start_dt -= timedelta(days=1)
                elif (file_dt - start_dt).total_seconds() > 82800:
                    start_dt += timedelta(days=1)
                return int(round(start_dt.timestamp() * 1000))
        # Fallback to file save time minus 60s
        return int(round((file_dt.timestamp() - 60.0) * 1000))
    if perf and isinstance(perf.get("challenge_start_utc"), int):
        return perf["challenge_start_utc"]
    return None


def parse_stats_csv(path: str, perf: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
    """Parse a KovaaK's Stats.csv file across all 4 scenario layouts."""
    with open(path, encoding="utf-8", errors="ignore") as f:
        lines = [ln.rstrip("\r\n") for ln in f]

    kills_rows: List[Dict[str, Any]] = []
    weapons: List[Dict[str, Any]] = []
    summary: Dict[str, str] = {}

    if not lines:
        return {"kills_rows": [], "weapons": [], "summary": {}, "stats_time_of_day_ms": None}

    idx = 0
    n = len(lines)
    # Section 1: Kill table
    if idx < n and lines[idx].startswith("Kill #"):
        hdr = [h.strip() for h in lines[idx].split(",")]
        idx += 1
        col_map = {h.lower(): i for i, h in enumerate(hdr)}
        while idx < n and lines[idx].strip():
            parts = [p.strip() for p in lines[idx].split(",")]
            idx += 1
            if len(parts) < 5:
                continue
            ts_str = parts[col_map.get("timestamp", 1)] if len(parts) > 1 else ""
            kills_rows.append({
                "kill_num": _safe_int(parts[col_map.get("kill #", 0)], len(kills_rows) + 1),
                "ts_str": ts_str,
                "ts_tod_ms": parse_tod_ms(ts_str),
                "bot": parts[col_map.get("bot", 2)] if len(parts) > 2 else "",
                "weapon": parts[col_map.get("weapon", 3)] if len(parts) > 3 else "",
                "ttk_s": _safe_float(parts[col_map.get("ttk", 4)], 0.0),
                "shots": _safe_int(parts[col_map.get("shots", 5)], 0),
                "hits": _safe_int(parts[col_map.get("hits", 6)], 0),
                "accuracy": _safe_float(parts[col_map.get("accuracy", 7)], 0.0),
                "damage_done": _safe_float(parts[col_map.get("damage done", 8)], 0.0),
                "damage_possible": _safe_float(parts[col_map.get("damage possible", 9)], 0.0),
                "overshots": _safe_int(parts[col_map.get("overshots", 12)], 0) if len(parts) > 12 else 0,
            })

    # Parse remaining sections (weapons table + key-value pairs)
    while idx < n:
        ln = lines[idx].strip()
        if not ln:
            idx += 1
            continue
        if ln.startswith("Weapon,"):
            idx += 1
            while idx < n and lines[idx].strip():
                parts = [p.strip() for p in lines[idx].split(",")]
                idx += 1
                if len(parts) >= 5 and parts[0]:
                    weapons.append({
                        "weapon": parts[0],
                        "shots": _safe_int(parts[1], 0),
                        "hits": _safe_int(parts[2], 0),
                        "damage_done": _safe_float(parts[3], 0.0),
                        "damage_possible": _safe_float(parts[4], 0.0),
                    })
            continue
        if "," in ln:
            k, v = ln.split(",", 1)
            k = k.strip().rstrip(":")
            v = v.strip()
            if k:
                summary[k] = v
        idx += 1

    # Derive canonical facts
    kills_val = _safe_int(summary.get("Kills"), len(kills_rows))
    hits_val = _safe_int(summary.get("Hit Count"))
    misses_val = _safe_int(summary.get("Miss Count"))
    if hits_val is None and weapons:
        hits_val = sum(w["hits"] for w in weapons if w.get("hits") is not None)
    if misses_val is None and weapons and hits_val is not None:
        total_shots = sum(w["shots"] for w in weapons if w.get("shots") is not None)
        misses_val = max(0, total_shots - hits_val)

    cs_tod = parse_tod_ms(summary.get("Challenge Start", ""))
    if cs_tod is not None:
        for row in kills_rows:
            rt = row.get("ts_tod_ms")
            if rt is not None:
                rel = rt - cs_tod
                if rel < -3600_000:
                    rel += 86400_000
                row["rel_ms"] = float(rel)
            else:
                row["rel_ms"] = None

    start_ms = compute_window_start_ms(path, summary, perf=perf)
    time_limit_s = (perf or {}).get("time_limit_s") or 60.0
    time_rem_s = _safe_float(summary.get("Time Remaining"), 0.0) or 0.0
    duration_ms = max(1000, int(round((time_limit_s - time_rem_s) * 1000.0)))
    end_ms = (start_ms + duration_ms) if start_ms is not None else None

    scenario = summary.get("Scenario") or os.path.basename(path).split(" - Challenge - ")[0]

    return {
        "scenario": scenario,
        "window_start_epoch_ms": start_ms,
        "window_end_epoch_ms": end_ms,
        "duration_ms": duration_ms,
        "stats_time_of_day_ms": cs_tod,
        "kills_rows": kills_rows,
        "weapons": weapons,
        "summary": summary,
        "facts": {
            "kills": kills_val,
            "deaths": _safe_int(summary.get("Deaths"), 0),
            "hits": hits_val,
            "misses": misses_val,
            "score": _safe_float(summary.get("Score")),
            "avg_ttk_s": _safe_float(summary.get("Avg TTK")),
            "fight_time_s": _safe_float(summary.get("Fight Time")),
            "overshots": _safe_int(summary.get("Total Overshots"), 0),
            "damage_done": _safe_float(summary.get("Damage Done")),
        },
    }


def _read_varint(buf: bytes, i: int) -> Tuple[int, int]:
    val = 0
    shift = 0
    while True:
        b = buf[i]
        i += 1
        val |= (b & 0x7F) << shift
        if not (b & 0x80):
            return val, i
        shift += 7


def _parse_pb(buf: bytes) -> List[Tuple[int, int, Any]]:
    i = 0
    n = len(buf)
    out: List[Tuple[int, int, Any]] = []
    while i < n:
        tag, i = _read_varint(buf, i)
        fn, wt = tag >> 3, tag & 7
        if wt == 0:
            v, i = _read_varint(buf, i)
        elif wt == 1:
            v = struct.unpack_from("<d", buf, i)[0]
            i += 8
        elif wt == 2:
            ln, i = _read_varint(buf, i)
            v = buf[i : i + ln]
            i += ln
        elif wt == 5:
            v = struct.unpack_from("<f", buf, i)[0]
            i += 4
        else:
            raise ValueError(f"Unsupported protobuf wire type {wt}")
        out.append((fn, wt, v))
    return out


_PERF_FIELD_MAP = {
    2: ("shotsFired", "int"),
    3: ("shotsHit", "int"),
    4: ("shotsMissed", "int"),
    5: ("damageDone", "float"),
    6: ("damagePossible", "float"),
    7: ("score", "float"),
    8: ("kills", "int"),
    10: ("overshots", "int"),
}


def parse_perf_file(path: str) -> Dict[str, Any]:
    """Parse KovaaK's Performance.perf protobuf file."""
    with open(path, "rb") as f:
        blob = f.read()
    top = _parse_pb(blob)

    header: Dict[str, Any] = {
        "scenario_name": None,
        "scenario_hash": None,
        "challenge_start_utc": None,
        "time_limit_s": 60.0,
        "added_bots": [],
        "map_name": None,
        "timescale": 1.0,
    }
    events: List[Dict[str, Any]] = []

    for fn, wt, v in top:
        if fn == 1 and wt == 2:
            for hfn, hwt, hv in _parse_pb(v):
                if hfn == 1 and hwt == 2:
                    header["scenario_name"] = hv.decode("utf-8", "ignore")
                elif hfn == 2 and hwt == 2:
                    header["scenario_hash"] = hv.decode("utf-8", "ignore")
                elif hfn == 3 and hwt == 0:
                    header["challenge_start_utc"] = hv
                elif hfn == 5 and hwt == 2:
                    for pfn, pwt, pv in _parse_pb(hv):
                        if pfn == 1 and pwt == 5:
                            header["time_limit_s"] = float(pv)
                        elif pfn == 3 and pwt == 2:
                            header["added_bots"].append(pv.decode("utf-8", "ignore"))
                        elif pfn == 8 and pwt == 2:
                            header["map_name"] = pv.decode("utf-8", "ignore")
                        elif pfn == 10 and pwt == 5:
                            header["timescale"] = float(pv)
        elif fn == 2 and wt == 2:
            rel_ms = 0.0
            payload_items: List[Tuple[str, Any]] = []
            for efn, ewt, ev in _parse_pb(v):
                if efn == 1 and ewt == 5:
                    rel_ms = float(ev) * 1000.0
                elif efn in _PERF_FIELD_MAP and ewt == 2:
                    pname, pkind = _PERF_FIELD_MAP[efn]
                    sub = _parse_pb(ev)
                    val = sub[0][2] if sub else 0
                    payload_items.append((pname, int(val) if pkind == "int" else float(val)))
            for pname, pval in payload_items:
                ev_dict: Dict[str, Any] = {
                    "relative_ms": rel_ms,
                    "source": "performance",
                    "payload_type": pname,
                }
                if isinstance(pval, int):
                    ev_dict["count"] = pval
                else:
                    ev_dict["delta"] = pval
                events.append(ev_dict)

    return {**header, "events": events}


def perf_per_second_timeline(events: List[Dict[str, Any]], duration_s: int = 60) -> List[Dict[str, Any]]:
    """Aggregate performance events into per-second timeline buckets."""
    buckets: Dict[int, Dict[str, Any]] = {
        sec: {
            "sec": sec,
            "shots_fired": 0,
            "shots_hit": 0,
            "shots_missed": 0,
            "kills": 0,
            "overshots": 0,
            "damage_done": 0.0,
            "damage_possible": 0.0,
            "score": 0.0,
            "accuracy": None,
        }
        for sec in range(max(1, duration_s))
    }
    for e in events or []:
        rel = e.get("relative_ms")
        if rel is None:
            continue
        sec = max(0, min(duration_s - 1, int(rel // 1000.0)))
        b = buckets[sec]
        pt = e.get("payload_type")
        if pt == "shotsFired":
            b["shots_fired"] += int(e.get("count", 0))
        elif pt == "shotsHit":
            b["shots_hit"] += int(e.get("count", 0))
        elif pt == "shotsMissed":
            b["shots_missed"] += int(e.get("count", 0))
        elif pt == "kills":
            b["kills"] += int(e.get("count", 0))
        elif pt == "overshots":
            b["overshots"] += int(e.get("count", 0))
        elif pt == "damageDone":
            b["damage_done"] += float(e.get("delta", 0.0))
        elif pt == "damagePossible":
            b["damage_possible"] += float(e.get("delta", 0.0))
        elif pt == "score":
            b["score"] += float(e.get("delta", 0.0))

    out = []
    for sec in sorted(buckets.keys()):
        b = buckets[sec]
        sf = b["shots_fired"]
        b["accuracy"] = (b["shots_hit"] / sf) if sf > 0 else None
        out.append(b)
    return out


def _trace_stats(records: List[Tuple[float, int, int, int]]) -> Dict[str, Any]:
    if len(records) < 2:
        return {"sample_count": len(records), "median_dt_ms": None, "polling_hz": None}
    dts = [b[0] - a[0] for a, b in zip(records, records[1:]) if b[0] > a[0]]
    med_dt = statistics.median(dts) if dts else None
    hz = (1000.0 / med_dt) if (med_dt and med_dt > 0) else None
    return {"sample_count": len(records), "median_dt_ms": med_dt, "polling_hz": hz}


def parse_acri_trace(path: str, window_start_ms: Optional[int] = None) -> Optional[Dict[str, Any]]:
    """Read Aiming Cookie ACRI v2 binary trace (*.bin)."""
    if not path or not os.path.exists(path):
        return None
    with open(path, "rb") as f:
        blob = f.read()
    if len(blob) < 832 or blob[:4] != b"ACRI":
        return None
    ver = struct.unpack_from("<I", blob, 4)[0]
    hs = 832
    n = (len(blob) - hs) // 20
    raw_recs = [struct.unpack_from("<qiiI", blob, hs + i * 20) for i in range(n)]
    if not raw_recs:
        return None
    w0 = window_start_ms if window_start_ms is not None else raw_recs[0][0]
    records = [(float(t - w0), int(dx), int(dy), int(btn)) for t, dx, dy, btn in raw_recs]
    meta = _trace_stats(records)
    return {
        "format": f"acri_v{ver}",
        "abs_start_ms": raw_recs[0][0],
        "records": records,
        **meta,
    }


def write_krun_gz(path: str, payload: Dict[str, Any]) -> None:
    """Write AI Coach native compressed run archive (*.krun.gz)."""
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    raw = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    tmp = path + ".tmp"
    with gzip.open(tmp, "wb", compresslevel=6) as gz:
        gz.write(raw)
    os.replace(tmp, path)


def parse_krun_gz(path: str) -> Optional[Dict[str, Any]]:
    """Read AI Coach native compressed run archive (*.krun.gz)."""
    if not path or not os.path.exists(path):
        return None
    with gzip.open(path, "rb") as gz:
        data = json.loads(gz.read().decode("utf-8"))
    raw_trace = data.get("trace") or []
    records = [(float(r[0]), int(r[1]), int(r[2]), int(r[3])) for r in raw_trace]
    dt_us = [int(r[4]) for r in raw_trace if len(r) > 4]
    meta = _trace_stats(records)
    if dt_us and len(dt_us) > 2:
        pos_dts = [d for d in dt_us if d > 0]
        if pos_dts:
            med_us = statistics.median(pos_dts)
            meta["median_dt_ms"] = med_us / 1000.0
            meta["polling_hz"] = 1_000_000.0 / med_us if med_us > 0 else meta["polling_hz"]
    data["records"] = records
    data["trace_meta"] = meta
    return data


def find_matching_kovaak_files(
    run_base_name: str,
    stats_dir: str = KOVAAK_STATS_DIR,
    perf_dir: str = KOVAAK_PERF_DIR,
) -> Tuple[Optional[str], Optional[str]]:
    """Find matching KovaaK's Stats.csv and Performance.perf for a run stem."""
    st = os.path.join(stats_dir, f"{run_base_name} Stats.csv")
    pf = os.path.join(perf_dir, f"{run_base_name} Performance.perf")
    return (st if os.path.exists(st) else None, pf if os.path.exists(pf) else None)


def parse_refleks_file(
    path: str,
    bz_exe: str = DEFAULT_BZ_EXE,
    stats_dir: str = KOVAAK_STATS_DIR,
    perf_dir: str = KOVAAK_PERF_DIR,
) -> Optional[Dict[str, Any]]:
    """Parse RefleK's .refleks (RFLK v2 + zstd) and pair with KovaaK's Stats/Perf."""
    if not path or not os.path.exists(path):
        return None
    with open(path, "rb") as f:
        raw = f.read()
    if len(raw) < 18 or raw[:4] != b"RFLK":
        return None
    if not os.path.exists(bz_exe):
        return None

    with tempfile.TemporaryDirectory() as tmpdir:
        zst_path = os.path.join(tmpdir, "payload.zst")
        out_path = os.path.join(tmpdir, "payload")
        with open(zst_path, "wb") as zf:
            zf.write(raw[14:])
        subprocess.run(
            [bz_exe, "x", "-y", f"-o:{tmpdir}", zst_path],
            capture_output=True,
            check=False,
        )
        if not os.path.exists(out_path):
            return None
        with open(out_path, "rb") as pf:
            payload = pf.read()

    pos = 0
    blocks: List[bytes] = []
    while pos + 4 <= len(payload) and len(blocks) < 6:
        ln = struct.unpack_from("<I", payload, pos)[0]
        pos += 4
        if pos + ln > len(payload):
            break
        blocks.append(payload[pos : pos + ln])
        pos += ln

    if len(blocks) < 4:
        return None

    run_name = blocks[0].decode("utf-8", "ignore")
    b3 = blocks[3]
    if len(b3) < 4:
        return None
    cnt = struct.unpack_from("<I", b3, 0)[0]
    max_cnt = min(cnt, (len(b3) - 4) // 20)
    abs_recs = [struct.unpack_from("<qiiI", b3, 4 + i * 20) for i in range(max_cnt)]

    csv_path, perf_path = find_matching_kovaak_files(run_name, stats_dir=stats_dir, perf_dir=perf_dir)
    perf_data = None
    if perf_path:
        try:
            perf_data = parse_perf_file(perf_path)
        except (OSError, ValueError, TypeError, IndexError, OverflowError, struct.error):
            perf_data = None
    stats_data = None
    if csv_path:
        try:
            stats_data = parse_stats_csv(csv_path, perf=perf_data)
        except (OSError, ValueError, TypeError, KeyError, IndexError, OverflowError):
            stats_data = None

    w0 = None
    if stats_data and stats_data.get("window_start_epoch_ms"):
        w0 = stats_data["window_start_epoch_ms"]
    elif abs_recs:
        w0 = abs_recs[0][0]

    records: List[Tuple[float, int, int, int]] = []
    if abs_recs:
        prev_x, prev_y = abs_recs[0][1], abs_recs[0][2]
        records.append((float(abs_recs[0][0] - w0), 0, 0, int(abs_recs[0][3])))
        for t, ax, ay, btn in abs_recs[1:]:
            records.append((float(t - w0), int(ax - prev_x), int(ay - prev_y), int(btn)))
            prev_x, prev_y = ax, ay

    meta = _trace_stats(records)
    return {
        "run_name": run_name,
        "stats": stats_data,
        "perf": perf_data,
        "records": records,
        "trace_meta": meta,
        "csv_path": csv_path,
        "perf_path": perf_path,
    }
