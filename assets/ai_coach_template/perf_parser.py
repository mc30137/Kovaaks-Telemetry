#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Parsers for KovaaK's Stats.csv, Performance.perf (protobuf), ACRI trace,
RefleK's .refleks (RFLK v2 + zstd), and AI Coach native .krun.gz files.
Pure Python 3.8+ standard library.
"""
from __future__ import annotations

import csv
import gzip
import json
import math
import os
import re
import shutil
import statistics
import struct
import subprocess
import sys
import tempfile
from contextlib import ExitStack
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

from coach_document_io import _sibling_tmp, load_json, read_json, safe_windows_filename

CST = timezone(timedelta(hours=8))
MAX_TIMELINE_SECONDS = 3600


def _parse_steam_library_paths(vdf_path: str) -> List[str]:
    """Parse Steam's libraryfolders.vdf and return library root paths."""
    paths: List[str] = []
    try:
        with open(vdf_path, encoding="utf-8-sig") as f:
            txt = f.read()
        for m in re.finditer(r'"path"\s+"([^"]+)"', txt, re.IGNORECASE):
            raw = m.group(1).replace("\\\\", "\\").strip()
            if raw and os.path.isdir(raw):
                paths.append(raw)
    except (OSError, UnicodeError):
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
        data = load_json(cfg_path)
        if isinstance(data, dict):
            val = data.get("kovaaks_game_dir")
            if isinstance(val, str) and val.strip():
                return val.strip()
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
    m = _TOD_RE.match(ts_str.strip()) if isinstance(ts_str, str) else None
    if not m:
        return None
    hh, mm, ss = int(m.group(1)), int(m.group(2)), int(m.group(3))
    if hh >= 24 or mm >= 60 or ss >= 60:
        return None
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
        number = float(s)
        return number if math.isfinite(number) else default
    except (TypeError, ValueError, OverflowError):
        return default


def _safe_int(v: Any, default: Optional[int] = None) -> Optional[int]:
    f = _safe_float(v)
    if f is None or not f.is_integer() or not 0 <= f <= 0xFFFFFFFF:
        return default
    return int(f)


def _seconds(v: Any) -> Optional[float]:
    value = _safe_float(v)
    return value if value is not None and value >= 0 else None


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


def _csv_fields(line: str) -> List[str]:
    try:
        return [field.strip() for field in next(csv.reader([line], strict=True))]
    except csv.Error as exc:
        raise ValueError("Malformed CSV row") from exc


def parse_stats_csv(path: str, perf: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
    """Parse a KovaaK's Stats.csv file across all 4 scenario layouts."""
    with open(path, encoding="utf-8-sig") as f:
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
        hdr = [h.lower() for h in _csv_fields(lines[idx].rstrip(","))]
        idx += 1
        while idx < n and lines[idx].strip():
            parts = _csv_fields(lines[idx])
            idx += 1
            if len(parts) < 5 or len(parts) < len(hdr):
                continue
            # Short legacy headers omit optional fields. Never read a different
            # column (e.g. Distance) as a missing TTK.
            row = dict(zip(hdr, parts))
            ts_str = row.get("timestamp", "")
            kills_rows.append({
                "kill_num": _safe_int(row.get("kill #"), len(kills_rows) + 1),
                "ts_str": ts_str,
                "ts_tod_ms": parse_tod_ms(ts_str),
                "bot": row.get("bot", row.get("target", "")),
                "weapon": row.get("weapon", ""),
                "ttk_s": _seconds(row.get("ttk")),
                "shots": _safe_int(row.get("shots")),
                "hits": _safe_int(row.get("hits")),
                "accuracy": _safe_float(row.get("accuracy")),
                "damage_done": _safe_float(row.get("damage done")),
                "damage_possible": _safe_float(row.get("damage possible")),
                "overshots": _safe_int(row.get("overshots")),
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
                parts = _csv_fields(lines[idx])
                idx += 1
                if len(parts) >= 5 and parts[0]:
                    weapons.append({
                        "weapon": parts[0],
                        "shots": _safe_int(parts[1]),
                        "hits": _safe_int(parts[2]),
                        "damage_done": _safe_float(parts[3], 0.0),
                        "damage_possible": _safe_float(parts[4], 0.0),
                    })
            continue
        if "," in ln:
            k, v = ln.split(",", 1)
            k = k.strip().rstrip(":")
            v = v.strip()
            if v.startswith('"'):
                v = ",".join(_csv_fields(v))
            if k:
                summary[k] = v
        idx += 1

    if not summary and not kills_rows and not weapons:
        raise ValueError("Missing Stats.csv summary")

    # Derive canonical facts
    kills_val = _safe_int(summary.get("Kills"), len(kills_rows))
    hits_val = _safe_int(summary.get("Hit Count"))
    misses_val = _safe_int(summary.get("Miss Count"))
    if "Hit Count" not in summary and weapons and all(w["hits"] is not None for w in weapons):
        hits_val = sum(w["hits"] for w in weapons)
    if ("Miss Count" not in summary and weapons and hits_val is not None
            and all(w["shots"] is not None for w in weapons)):
        total_shots = sum(w["shots"] for w in weapons)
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
    time_limit_s = _seconds((perf or {}).get("time_limit_s", 60.0))
    time_rem_s = _seconds(summary.get("Time Remaining", 0.0))
    if not time_limit_s or time_rem_s is None or time_rem_s > time_limit_s:
        raise ValueError("Invalid challenge duration")
    elapsed_ms = (time_limit_s - time_rem_s) * 1000.0
    if not math.isfinite(elapsed_ms):
        raise ValueError("Invalid challenge duration")
    duration_ms = max(1000, int(round(elapsed_ms)))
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
            "avg_ttk_s": _seconds(summary.get("Avg TTK")),
            "fight_time_s": _seconds(summary.get("Fight Time")),
            "overshots": _safe_int(summary.get("Total Overshots"), 0),
            "damage_done": _safe_float(summary.get("Damage Done")),
        },
    }


def _read_varint(buf: bytes, i: int) -> Tuple[int, int]:
    val = 0
    shift = 0
    while True:
        if i >= len(buf) or (shift == 63 and buf[i] > 1):
            raise ValueError("Truncated or overflowing protobuf varint")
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
        if not 0 < fn < 2**29:
            raise ValueError("Invalid protobuf field number")
        if (wt == 1 and n - i < 8) or (wt == 5 and n - i < 4):
            raise ValueError("Truncated fixed-width protobuf field")
        if wt == 0:
            v, i = _read_varint(buf, i)
        elif wt == 1:
            v = struct.unpack_from("<d", buf, i)[0]
            i += 8
        elif wt == 2:
            ln, i = _read_varint(buf, i)
            if ln > n - i:
                raise ValueError("Truncated protobuf message")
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
    if not top:
        raise ValueError("Empty performance file")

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
        if fn in (1, 2) and wt != 2:
            raise ValueError("Invalid performance message type")
        if fn == 1 and wt == 2:
            for hfn, hwt, hv in _parse_pb(v):
                if hfn == 1 and hwt == 2:
                    header["scenario_name"] = hv.decode("utf-8")
                elif hfn == 2 and hwt == 2:
                    header["scenario_hash"] = hv.decode("utf-8")
                elif hfn == 3 and hwt == 0:
                    header["challenge_start_utc"] = hv
                elif hfn == 5 and hwt == 2:
                    for pfn, pwt, pv in _parse_pb(hv):
                        if pfn == 1 and pwt == 5:
                            header["time_limit_s"] = float(pv)
                        elif pfn == 3 and pwt == 2:
                            header["added_bots"].append(pv.decode("utf-8"))
                        elif pfn == 8 and pwt == 2:
                            header["map_name"] = pv.decode("utf-8")
                        elif pfn == 10 and pwt == 5:
                            header["timescale"] = float(pv)
        elif fn == 2 and wt == 2:
            rel_ms = 0.0
            payload_items: List[Tuple[str, Any]] = []
            for efn, ewt, ev in _parse_pb(v):
                if efn == 1 and ewt == 5:
                    if not math.isfinite(ev) or ev < 0:
                        raise ValueError("Invalid performance event time")
                    rel_ms = float(ev) * 1000.0
                elif efn in _PERF_FIELD_MAP:
                    if ewt != 2:
                        raise ValueError("Invalid event payload type")
                    pname, pkind = _PERF_FIELD_MAP[efn]
                    sub = _parse_pb(ev)
                    # Match the desktop reader: last field 1 wins; only an
                    # empty submessage may omit the default zero.
                    field = next((item for item in reversed(sub) if item[0] == 1), None)
                    if sub and field is None:
                        raise ValueError("Missing event value")
                    _, wire, val = field or (1, 0, 0)
                    if pkind == "int":
                        if wire != 0 or val > 0xFFFFFFFF:
                            raise ValueError("Invalid event count")
                    elif wire not in (0, 5) or not math.isfinite(val):
                        raise ValueError("Invalid event delta")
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

    if any(not math.isfinite(header[k]) or header[k] <= 0 for k in ("time_limit_s", "timescale")):
        raise ValueError("Invalid performance duration or timescale")
    return {**header, "events": events}


def perf_per_second_timeline(events: List[Dict[str, Any]], duration_s: int = 60) -> List[Dict[str, Any]]:
    """Aggregate performance events into per-second timeline buckets."""
    # Same upper bound as the desktop per-second chart. Do not manufacture
    # a shortened timeline when the input duration is invalid.
    if type(duration_s) is not int or not 0 < duration_s <= MAX_TIMELINE_SECONDS:
        return []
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
        for sec in range(duration_s)
    }
    for e in events or []:
        if not isinstance(e, dict):
            return []
        rel, count, delta = e.get("relative_ms"), e.get("count", 0), e.get("delta", 0)
        if (type(rel) not in (int, float) or _seconds(rel) is None
                or type(count) is not int or not 0 <= count <= 0xFFFFFFFF
                or type(delta) not in (int, float) or _safe_float(delta) is None):
            return []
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
    raw = json.dumps(payload, ensure_ascii=False, separators=(",", ":"), allow_nan=False).encode("utf-8")
    with ExitStack() as cleanup:
        tmp = _sibling_tmp(Path(path), cleanup)
        with gzip.open(tmp, "wb", compresslevel=6) as gz:
            gz.write(raw)
        os.replace(tmp, path)


def parse_krun_gz(path: str) -> Optional[Dict[str, Any]]:
    """Read AI Coach native compressed run archive (*.krun.gz)."""
    if not path or not os.path.exists(path):
        return None
    with gzip.open(path, "rt", encoding="utf-8-sig") as gz:
        data = read_json(gz)
    if not isinstance(data, dict):
        raise ValueError("Expected a run object")
    stats, perf = data.get("stats") or {}, data.get("perf")
    if not isinstance(stats, dict) or (perf is not None and not isinstance(perf, dict)):
        raise ValueError("Invalid run metadata")
    for section in (data, stats):
        duration = section.get("duration_ms", 60000)
        if type(duration) not in (int, float) or not 0 < duration <= sys.float_info.max:
            raise ValueError("Invalid analysis duration")
    for rows in (stats.get("weapons", []), stats.get("kills_rows", []), (perf or {}).get("events", [])):
        if not isinstance(rows, list) or any(not isinstance(row, dict) for row in rows):
            raise ValueError("Invalid run table")
    raw_trace = data.get("trace", [])
    if not isinstance(raw_trace, list) or any(
            not isinstance(r, list) or len(r) < 4 or type(r[0]) not in (int, float)
            or not math.isfinite(r[0]) or any(type(v) is not int for v in r[1:5])
            for r in raw_trace):
        raise ValueError("Invalid trace row")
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
    if not safe_windows_filename(run_base_name):
        return None, None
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

    run_name = blocks[0].decode("utf-8-sig")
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
