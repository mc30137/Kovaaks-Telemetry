#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Unified multi-source run discovery, deduplication, and lazy disk cache.

Sources (priority high -> low for traced runs):
  1. native      : <AI Coach>\\data\\runs\\**\\*.krun.gz
  2. ac_run      : %APPDATA%\\com.aimingcookie.desktop\\runs\\*\\meta.json
  3. refleks     : ~\\.refleks\\runs\\*.refleks (+ matching KovaaK CSV/Perf)
  4. kovaak_csv  : <Steam>\\...\\FPSAimTrainer\\stats\\*Stats.csv (outcome-only fallback)

Pure Python 3.8+ standard library. Read-only on external app directories.
"""
from __future__ import annotations

import glob
import json
import struct
import subprocess
import os
import sys
import time
import zlib
from contextlib import ExitStack
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

from coach_document_io import _sibling_tmp, load_json as _load_json, safe_windows_filename
import kinematics as km
import perf_parser as pp
import sce_parser as sp

CST = timezone(timedelta(hours=8))
BASE_DIR = os.path.dirname(os.path.abspath(__file__))
DATA_DIR = os.path.join(BASE_DIR, "data")
NATIVE_RUNS_DIR = os.path.join(DATA_DIR, "runs")
CACHE_PATH = os.path.join(DATA_DIR, "cache_index.json")

AC_ROOT = os.path.join(os.environ.get("APPDATA", ""), "com.aimingcookie.desktop")
REFLEKS_RUNS_DIR = os.path.join(os.path.expanduser("~"), ".refleks", "runs")
KOVAAK_STATS_DIR = pp.KOVAAK_STATS_DIR
KOVAAK_PERF_DIR = pp.KOVAAK_PERF_DIR

SOURCE_PRIORITY = {
    "native": 0,
    "ac_run": 1,
    "refleks": 2,
    "kovaak_csv": 3,
}


def _valid_start(value: Any) -> bool:
    if type(value) not in (int, float) or not value > 0:
        return False
    try:
        datetime.fromtimestamp(value / 1000.0, tz=CST)
        return True
    except (ValueError, OSError, OverflowError):
        return False


def _valid_run(entry: Dict[str, Any]) -> bool:
    duration = entry.get("duration_ms")
    facts = entry.get("facts")
    return (isinstance(entry.get("scenario"), str) and _valid_start(entry.get("window_start_epoch_ms"))
            and type(duration) in (int, float) and 0 < duration <= sys.float_info.max
            and isinstance(facts, dict) and all(
                facts.get(key) is None or type(facts[key]) is int and 0 <= facts[key] <= 0xFFFFFFFF
                for key in ("hits", "misses", "kills", "deaths", "overshots")))


def format_epoch_local(epoch_ms: Optional[int]) -> str:
    if not epoch_ms:
        return "—"
    dt = datetime.fromtimestamp(epoch_ms / 1000.0, tz=CST)
    return dt.strftime("%Y-%m-%d %H:%M")


def canonical_run_key(scenario: str, start_ms: Optional[int]) -> str:
    if start_ms is None:
        return f"unknown|{(scenario or '').strip().lower()}"
    dt = datetime.fromtimestamp(start_ms / 1000.0, tz=CST)
    return f"{dt.strftime('%Y-%m-%dT%H:%M:%S')}|{(scenario or '').strip().lower()}"


class CacheIndex:
    """Persistent lightweight index mapping source files -> facts & scalar metrics."""

    def __init__(self, path: str = CACHE_PATH):
        self.path = path
        self.dirty = False
        raw = _load_json(path, {}) or {}
        if (not isinstance(raw, dict) or raw.get("engine_version") != km.ENGINE_VERSION
                or not isinstance(raw.get("entries"), dict)):
            self.entries: Dict[str, Dict[str, Any]] = {}
            self.dirty = True
        else:
            self.entries = raw.get("entries") or {}

    def get(self, file_path: str) -> Optional[Dict[str, Any]]:
        item = self.entries.get(file_path)
        if not isinstance(item, dict):
            return None
        if os.path.basename(file_path) == "overview.json":
            if not isinstance(item.get("overview"), dict) or not isinstance(item.get("scenario"), str):
                return None
        elif (not isinstance(item.get("source"), str) or item["source"] not in SOURCE_PRIORITY
              or not isinstance(item.get("domain"), str) or not _valid_run(item)):
            return None
        try:
            st = os.stat(file_path)
            if item.get("size") == st.st_size and item.get("mtime_ns") == st.st_mtime_ns:
                return item
        except OSError:
            return None
        return None

    def put(self, file_path: str, payload: Dict[str, Any]) -> None:
        try:
            st = os.stat(file_path)
            payload["size"] = st.st_size
            payload["mtime_ns"] = st.st_mtime_ns
            self.entries[file_path] = payload
            self.dirty = True
        except OSError:
            pass

    def save(self) -> None:
        if not self.dirty:
            return
        # 可重建的索引不是复盘账本。各写者独立暂存，最后一份完整快照获胜；
        # 某项缓存未保留最多下次重算，不能令已交付的简报报告失败。
        try:
            with ExitStack() as cleanup:
                path = Path(self.path)
                tmp = _sibling_tmp(path, cleanup)
                with tmp.open("w", encoding="utf-8") as f:
                    json.dump({"engine_version": km.ENGINE_VERSION, "entries": self.entries},
                              f, ensure_ascii=False, allow_nan=False)
                # Windows 对同一目标并行 rename 可能返回临时拒绝访问/共享冲突，
                # 即使两个源文件均已关闭。只重试明确的系统冲突码，等待总上限 310ms。
                for attempt in range(6):
                    try:
                        os.replace(tmp, path)
                        break
                    except OSError as exc:
                        if getattr(exc, "winerror", None) not in (5, 32, 33) or attempt == 5:
                            raise
                        time.sleep(0.01 * 2**attempt)
        except (OSError, ValueError, TypeError, RecursionError) as exc:
            print(f"[sources] 未能写入可重建的索引缓存：{exc}", file=sys.stderr)
            return
        self.dirty = False


def index_ac_analyses(cache: Optional[CacheIndex] = None) -> Dict[int, Dict[str, Any]]:
    """Index all finished Aiming Cookie analyses/<id>/ directories (cached)."""
    base = os.path.join(AC_ROOT, "analyses")
    out: Dict[int, Dict[str, Any]] = {}
    if not os.path.isdir(base):
        return out
    for name in os.listdir(base):
        if not name.isdecimal():
            continue
        aid = int(name)
        adir = os.path.join(base, name)
        ov_p = os.path.join(adir, "overview.json")
        cached = cache.get(ov_p) if cache else None
        if cached:
            item = dict(cached)
            item["dir"] = adir
            out[aid] = item
            continue
        ov = _load_json(ov_p)
        if not isinstance(ov, dict) or ov.get("status") != "done" or not isinstance(ov.get("scenario"), str):
            continue
        ev = _load_json(os.path.join(adir, "evidence.json"), {}) or {}
        window = ev.get("canonical_time_window") if isinstance(ev, dict) else None
        w0 = window.get("start_ms") if isinstance(window, dict) else None
        item = {
            "id": aid,
            "scenario": ov.get("scenario"),
            "analysis_type": ov.get("analysis_type"),
            "completed_at": ov.get("completed_at"),
            "window_start_epoch_ms": w0,
            "overview": ov,
        }
        if cache is not None:
            cache.put(ov_p, dict(item))
        item["dir"] = adir
        out[aid] = item
    return dict(sorted(out.items()))


def _scan_kovaak_csvs(cache: CacheIndex) -> Tuple[List[Dict[str, Any]], Dict[str, Dict[str, Any]]]:
    """Scan KovaaK's Stats.csv directory using cache; returns (entries, stem_lookup)."""
    entries: List[Dict[str, Any]] = []
    stem_map: Dict[str, Dict[str, Any]] = {}
    if not os.path.isdir(KOVAAK_STATS_DIR):
        return entries, stem_map

    for p in glob.glob(os.path.join(KOVAAK_STATS_DIR, "* Stats.csv")):
        stem = os.path.basename(p)[: -len(" Stats.csv")]
        perf_p = os.path.join(KOVAAK_PERF_DIR, f"{stem} Performance.perf")
        perf_exists = os.path.exists(perf_p)
        cached = cache.get(p)
        if cached:
            entry = dict(cached)
            entry["source_path"] = p
            entry["csv_path"] = p
            entry["perf_path"] = perf_p if perf_exists else None
        else:
            try:
                st = pp.parse_stats_csv(p, perf=None)
            except (OSError, ValueError, TypeError, KeyError, IndexError, OverflowError):
                continue
            w0 = st.get("window_start_epoch_ms")
            if not w0:
                continue
            dom = km.classify_domain(st["scenario"], st, None)
            entry = {
                "source": "kovaak_csv",
                "has_trace": False,
                "scenario": st["scenario"],
                "domain": dom,
                "window_start_epoch_ms": w0,
                "duration_ms": st["duration_ms"],
                "facts": st["facts"],
                "summary": {
                    k: st["summary"].get(k)
                    for k in ("Horiz Sens", "Vert Sens", "Sens Scale", "DPI", "FOV", "FOVScale", "Resolution")
                    if st["summary"].get(k)
                },
                "metrics": None,
                "source_path": p,
                "csv_path": p,
                "perf_path": perf_p if perf_exists else None,
            }
            cache.put(p, {k: v for k, v in entry.items() if k not in ("source_path", "csv_path", "perf_path")})
        entries.append(entry)
        stem_map[stem] = entry
    return entries, stem_map


def _scan_native_runs(cache: CacheIndex) -> List[Dict[str, Any]]:
    entries: List[Dict[str, Any]] = []
    if not os.path.isdir(NATIVE_RUNS_DIR):
        return entries
    for p in glob.glob(os.path.join(NATIVE_RUNS_DIR, "**", "*.krun.gz"), recursive=True):
        try:
            cached = cache.get(p)
            if isinstance(cached, dict):
                e = dict(cached)
                e["source_path"] = p
                e["trace_path"] = p
                entries.append(e)
                continue
            data = pp.parse_krun_gz(p)
            if not isinstance(data, dict) or not data:
                continue
            st = data.get("stats")
            if not isinstance(st, dict):
                st = {}
            pf = data.get("perf")
            if pf is not None and not isinstance(pf, dict):
                pf = None
            sc = data.get("scenario") or st.get("scenario") or "?"
            w0 = data.get("window_start_epoch_ms") or st.get("window_start_epoch_ms")
            dur = data.get("duration_ms", st.get("duration_ms", 60000))
            records = data.get("records")
            has_tr = isinstance(records, list) and len(records) >= 10
            raw_facts = st.get("facts")
            raw_summary = st.get("summary")
            facts_dict = raw_facts if isinstance(raw_facts, dict) else {}
            summary_dict = raw_summary if isinstance(raw_summary, dict) else {}
            e = {
                "source": "native",
                "has_trace": has_tr,
                "scenario": sc,
                "window_start_epoch_ms": w0,
                "duration_ms": dur,
                "facts": facts_dict,
                "summary": {
                    k: summary_dict.get(k)
                    for k in ("Horiz Sens", "Vert Sens", "Sens Scale", "DPI", "FOV", "FOVScale", "Resolution")
                    if summary_dict.get(k)
                },
                "metrics": None,
                "source_path": p,
                "trace_path": p,
                "csv_path": data.get("csv_path"),
                "perf_path": data.get("perf_path"),
            }
            if not _valid_run(e):
                continue
            e["domain"] = km.classify_domain(sc, st, pf)
            cache.put(p, {k: v for k, v in e.items() if k not in ("source_path", "trace_path")})
            entries.append(e)
        except (OSError, EOFError, ValueError, KeyError, IndexError, TypeError, AttributeError, OverflowError, RecursionError, zlib.error) as exc:
            print(f"[sources] 跳过损坏的 native run ({p}): {exc}", file=sys.stderr)
            continue
    return entries


def _scan_ac_runs(cache: CacheIndex) -> List[Dict[str, Any]]:
    entries: List[Dict[str, Any]] = []
    rdir = os.path.join(AC_ROOT, "runs")
    if not os.path.isdir(rdir):
        return entries
    for mp in glob.glob(os.path.join(rdir, "*", "meta.json")):
        r_folder = os.path.dirname(mp)
        rid_str = os.path.basename(r_folder)
        if not rid_str.isdecimal():
            continue
        rid = int(rid_str)
        cached = cache.get(mp)
        if cached:
            e = dict(cached)
            e["source_path"] = mp
            entries.append(e)
            continue

        meta = _load_json(mp)
        if not isinstance(meta, dict) or not meta:
            continue
        w0 = meta.get("window_start_epoch_ms")
        sc = meta.get("scenario") or "?"
        if not isinstance(sc, str) or not _valid_start(w0):
            continue
        if any(meta.get(k) is not None and not isinstance(meta[k], str)
               for k in ("mouse_trace_path", "video_path", "stats_path", "performance_path")):
            continue
        t_path = meta.get("mouse_trace_path")
        has_tr = meta.get("trace_state") == "attached" and bool(t_path) and os.path.exists(t_path)
        v_path = meta.get("video_path")
        has_vid = meta.get("video_state") == "attached" and bool(v_path) and os.path.exists(v_path)

        csv_p = meta.get("stats_path")
        ss_obj = meta.get("stats_summary") if isinstance(meta.get("stats_summary"), dict) else {}
        if not (csv_p and os.path.exists(csv_p)) and safe_windows_filename(ss_obj.get("file_name")):
            cand = os.path.join(KOVAAK_STATS_DIR, ss_obj["file_name"])
            if os.path.exists(cand):
                csv_p = cand
        perf_p = meta.get("performance_path")
        if not (perf_p and os.path.exists(perf_p)) and csv_p and csv_p.endswith(" Stats.csv"):
            cand = os.path.join(KOVAAK_PERF_DIR, os.path.basename(csv_p)[: -len(" Stats.csv")] + " Performance.perf")
            if os.path.exists(cand):
                perf_p = cand

        ss = ss_obj.get("summary") if isinstance(ss_obj.get("summary"), dict) else {}
        cfg = ss_obj.get("config") if isinstance(ss_obj.get("config"), dict) else {}
        facts = {
            "kills": pp._safe_int(ss.get("Kills"), 0),
            "deaths": pp._safe_int(ss.get("Deaths"), 0),
            "hits": pp._safe_int(ss.get("Hit Count")),
            "misses": pp._safe_int(ss.get("Miss Count")),
            "score": pp._safe_float(ss.get("Score")),
            "avg_ttk_s": pp._seconds(ss.get("Avg TTK")),
            "fight_time_s": pp._seconds(ss.get("Fight Time")),
            "overshots": pp._safe_int(ss.get("Total Overshots"), 0),
            "damage_done": pp._safe_float(ss.get("Damage Done")),
        }
        align_obj = meta.get("alignment_summary") if isinstance(meta.get("alignment_summary"), dict) else {}
        dur = align_obj.get("duration_ms", 60000)
        st_stub = {"facts": facts, "kills_rows": []}
        dom = km.classify_domain(sc, st_stub, None)
        e = {
            "source": "ac_run",
            "has_trace": has_tr,
            "scenario": sc,
            "domain": dom,
            "window_start_epoch_ms": w0,
            "duration_ms": dur,
            "facts": facts,
            "summary": {
                k: cfg.get(k)
                for k in ("Horiz Sens", "Vert Sens", "Sens Scale", "DPI", "FOV", "FOVScale", "Resolution")
                if cfg.get(k)
            },
            "metrics": None,
            "source_path": mp,
            "trace_path": t_path if has_tr else None,
            "video_path": v_path if has_vid else None,
            "csv_path": csv_p if (csv_p and os.path.exists(csv_p)) else None,
            "perf_path": perf_p if (perf_p and os.path.exists(perf_p)) else None,
            "ac_run_id": rid,
        }
        if not _valid_run(e):
            continue
        cache.put(mp, {k: v for k, v in e.items() if k != "source_path"})
        entries.append(e)
    return entries


def _scan_refleks_runs(cache: CacheIndex, csv_stem_map: Dict[str, Dict[str, Any]]) -> List[Dict[str, Any]]:
    """Index RefleK's .refleks files without decompressing (paired with KovaaK CSV by stem)."""
    entries: List[Dict[str, Any]] = []
    if not os.path.isdir(REFLEKS_RUNS_DIR):
        return entries
    for p in glob.glob(os.path.join(REFLEKS_RUNS_DIR, "*.refleks")):
        stem = os.path.basename(p)[: -len(".refleks")]
        try:
            fsize = os.path.getsize(p)
        except OSError:
            continue
        has_tr = fsize > 10000
        if not has_tr:
            continue  # No mouse trace in this .refleks; kovaak_csv already covers outcome!
        csv_entry = csv_stem_map.get(stem)
        if not csv_entry:
            continue
        cached = cache.get(p)
        e = {
            "source": "refleks",
            "has_trace": True,
            "scenario": csv_entry["scenario"],
            "domain": csv_entry["domain"],
            "window_start_epoch_ms": csv_entry["window_start_epoch_ms"],
            "duration_ms": csv_entry["duration_ms"],
            "facts": csv_entry["facts"],
            "summary": csv_entry.get("summary") or {},
            "metrics": cached.get("metrics") if cached else None,
            "distributions": cached.get("distributions") if cached else None,
            "source_path": p,
            "trace_path": p,
            "csv_path": csv_entry["csv_path"],
            "perf_path": csv_entry["perf_path"],
        }
        entries.append(e)
    return entries


def discover_unified_runs(cache: Optional[CacheIndex] = None) -> List[Dict[str, Any]]:
    """Discover, deduplicate, and sort all runs chronologically across all 4 sources."""
    own_cache = cache is None
    if cache is None:
        cache = CacheIndex()

    csv_entries, csv_stem_map = _scan_kovaak_csvs(cache)
    native_entries = _scan_native_runs(cache)
    ac_entries = _scan_ac_runs(cache)
    refleks_entries = _scan_refleks_runs(cache, csv_stem_map)
    analyses = index_ac_analyses(cache=cache)

    # Merge all candidates, preferring traced + higher priority sources
    all_raw = native_entries + ac_entries + refleks_entries + csv_entries
    # Sort chronologically first, then deduplicate within +-4000ms for same scenario
    all_raw = [e for e in all_raw if _valid_run(e)]
    all_raw.sort(key=lambda e: (e["window_start_epoch_ms"], 0 if e.get("has_trace") else 1, SOURCE_PRIORITY.get(e["source"], 9)))

    merged: List[Dict[str, Any]] = []
    by_scen: Dict[str, List[Dict[str, Any]]] = {}
    for e in all_raw:
        sc_low = (e["scenario"] or "").strip().lower()
        w0 = e["window_start_epoch_ms"]
        bucket = by_scen.setdefault(sc_low, [])
        # Check if previous entry within 4000ms matches
        dup_idx = None
        for idx in range(len(bucket) - 1, -1, -1):
            if abs(bucket[idx]["window_start_epoch_ms"] - w0) <= 4000:
                dup_idx = idx
                break
            if w0 - bucket[idx]["window_start_epoch_ms"] > 5000:
                break
        if dup_idx is None:
            bucket.append(e)
        else:
            cur = bucket[dup_idx]
            cur_rank = (0 if cur.get("has_trace") else 1, SOURCE_PRIORITY.get(cur["source"], 9))
            new_rank = (0 if e.get("has_trace") else 1, SOURCE_PRIORITY.get(e["source"], 9))
            if new_rank < cur_rank:
                # Preserve helpful auxiliary pointers (video_path, ac_run_id)
                if not e.get("video_path") and cur.get("video_path"):
                    e["video_path"] = cur["video_path"]
                if not e.get("ac_run_id") and cur.get("ac_run_id"):
                    e["ac_run_id"] = cur["ac_run_id"]
                bucket[dup_idx] = e
            else:
                if not cur.get("video_path") and e.get("video_path"):
                    cur["video_path"] = e["video_path"]
                if not cur.get("ac_run_id") and e.get("ac_run_id"):
                    cur["ac_run_id"] = e["ac_run_id"]

    for b in by_scen.values():
        merged.extend(b)

    # Attach ac_analysis_id if one exists within +-5000ms
    an_by_sc: Dict[str, List[Tuple[int, int]]] = {}
    for aid, info in analyses.items():
        if _valid_start(info.get("window_start_epoch_ms")) and isinstance(info.get("scenario"), str):
            an_by_sc.setdefault((info.get("scenario") or "").strip().lower(), []).append(
                (info["window_start_epoch_ms"], aid)
            )

    merged.sort(key=lambda e: e["window_start_epoch_ms"])
    for idx, e in enumerate(merged, start=1):
        e["seq_id"] = idx
        e["completed_at_local"] = format_epoch_local(e["window_start_epoch_ms"])
        e["date_str"] = e["completed_at_local"][:10]
        e["run_key"] = canonical_run_key(e["scenario"], e["window_start_epoch_ms"])
        sc_low = (e["scenario"] or "").strip().lower()
        e.setdefault("ac_analysis_id", None)
        for aw0, aid in an_by_sc.get(sc_low, []):
            if abs(aw0 - e["window_start_epoch_ms"]) <= 5000:
                e["ac_analysis_id"] = aid

    if own_cache:
        cache.save()
    return merged


def load_full_run(entry: Dict[str, Any], cache: Optional[CacheIndex] = None) -> Dict[str, Any]:
    """Load full stats, perf, raw records, and compute kinematics for a single RunEntry."""
    src = entry["source"]
    stats_data = None
    perf_data = None
    records: List[Tuple[float, int, int, int]] = []
    trace_meta: Dict[str, Any] = {}

    if src == "native":
        try:
            kdata = pp.parse_krun_gz(entry["trace_path"])
        except (OSError, EOFError, ValueError, KeyError, IndexError, TypeError, AttributeError, OverflowError, RecursionError, zlib.error) as exc:
            print(f"[sources] 读取 native run 失败 ({entry.get('trace_path')}): {exc}", file=sys.stderr)
            kdata = None
        if isinstance(kdata, dict) and kdata:
            raw_stats = kdata.get("stats")
            stats_data = raw_stats if isinstance(raw_stats, dict) else None
            raw_perf = kdata.get("perf")
            perf_data = raw_perf if isinstance(raw_perf, dict) else None
            raw_records = kdata.get("records")
            records = raw_records if isinstance(raw_records, list) else []
            raw_tmeta = kdata.get("trace_meta")
            trace_meta = raw_tmeta if isinstance(raw_tmeta, dict) else {}
    elif src == "refleks":
        try:
            rf = pp.parse_refleks_file(entry["trace_path"])
        except (OSError, EOFError, ValueError, TypeError, KeyError, IndexError, OverflowError, struct.error, subprocess.SubprocessError) as exc:
            print(f"[sources] 读取 refleks run 失败 ({entry.get('trace_path')}): {exc}", file=sys.stderr)
            rf = None
        if isinstance(rf, dict) and rf:
            stats_data = rf.get("stats")
            perf_data = rf.get("perf")
            records = rf.get("records") or []
            trace_meta = rf.get("trace_meta") or {}
    else:
        if entry.get("perf_path") and os.path.exists(entry["perf_path"]):
            try:
                perf_data = pp.parse_perf_file(entry["perf_path"])
            except (OSError, ValueError, TypeError, IndexError, OverflowError, struct.error):
                perf_data = None
        if entry.get("csv_path") and os.path.exists(entry["csv_path"]):
            try:
                stats_data = pp.parse_stats_csv(entry["csv_path"], perf=perf_data)
            except (OSError, ValueError, TypeError, KeyError, IndexError, OverflowError):
                stats_data = None
        if src == "ac_run" and entry.get("trace_path"):
            tr = pp.parse_acri_trace(entry["trace_path"], window_start_ms=entry.get("window_start_epoch_ms"))
            if tr:
                records = tr["records"]
                trace_meta = {
                    "sample_count": tr["sample_count"],
                    "median_dt_ms": tr["median_dt_ms"],
                    "polling_hz": tr["polling_hz"],
                }

    if stats_data is None:
        stats_data = {
            "scenario": entry["scenario"],
            "window_start_epoch_ms": entry["window_start_epoch_ms"],
            "duration_ms": entry["duration_ms"],
            "kills_rows": [],
            "summary": entry.get("summary") or {},
            "facts": entry.get("facts") or {},
        }

    weapons = stats_data.get("weapons") or []
    weapon_hint = weapons[0].get("weapon") if weapons else None
    krows = stats_data.get("kills_rows") or []
    bot_hint = krows[0].get("bot") if krows else None
    sce_info = sp.get_scenario_physics(entry["scenario"], weapon_hint=weapon_hint, bot_hint=bot_hint)

    dom = km.classify_domain(entry["scenario"], stats_data, perf_data, sce_info=sce_info)
    entry["domain"] = dom

    analysis = None
    # Tracking analysis also iterates two-second windows. Keep the source
    # metadata even when the time series is outside the chart range.
    if records and 0 < stats_data.get("duration_ms", 60000) <= pp.MAX_TIMELINE_SECONDS * 1000:
        analysis = km.analyze_run(
            dom,
            records,
            stats_data,
            perf_data,
            perf_timeline_fn=pp.perf_per_second_timeline,
        )
        entry["metrics"] = analysis["metrics"]
        entry["distributions"] = analysis["distributions"]
        if cache is not None:
            cache.put(
                entry["source_path"],
                {
                    "source": entry["source"],
                    "has_trace": entry["has_trace"],
                    "scenario": entry["scenario"],
                    "domain": dom,
                    "window_start_epoch_ms": entry["window_start_epoch_ms"],
                    "duration_ms": entry["duration_ms"],
                    "facts": entry.get("facts") or stats_data.get("facts") or {},
                    "summary": entry.get("summary") or {},
                    "metrics": analysis["metrics"],
                    "distributions": analysis["distributions"],
                    "trace_path": entry.get("trace_path"),
                    "video_path": entry.get("video_path"),
                    "csv_path": entry.get("csv_path"),
                    "perf_path": entry.get("perf_path"),
                    "ac_run_id": entry.get("ac_run_id"),
                },
            )
    else:
        dur_s = max(1, int(round(float(stats_data.get("duration_ms") or 60000) / 1000.0)))
        perf_evs = (perf_data or {}).get("events") or []
        spm = km.analyze_spm_curve(perf_evs, pp.perf_per_second_timeline, duration_s=dur_s)
        analysis = {
            "domain": dom,
            "metrics": {},
            "distributions": {},
            "events_summary": {},
            "spm_curve": spm,
        }

    return {
        "entry": entry,
        "stats": stats_data,
        "perf": perf_data,
        "sce": sce_info,
        "records": records,
        "trace_meta": trace_meta,
        "analysis": analysis,
    }


def ensure_baseline_metrics(entries: List[Dict[str, Any]], cache: CacheIndex) -> None:
    """Lazily compute and cache scalar metrics for traced baseline entries missing metrics."""
    for e in entries:
        if not e.get("has_trace") or e.get("metrics") is not None:
            continue
        load_full_run(e, cache=cache)


def get_storage_stats() -> Dict[str, Any]:
    """Summarize disk usage of native runs vs Aiming Cookie & RefleK's."""
    def folder_info(p: str) -> Tuple[int, float]:
        if not os.path.isdir(p):
            return 0, 0.0
        cnt = 0
        tot = 0
        for r, _ds, fs in os.walk(p):
            for fn in fs:
                fp = os.path.join(r, fn)
                try:
                    tot += os.path.getsize(fp)
                    cnt += 1
                except OSError:
                    pass
        return cnt, tot / (1024.0 * 1024.0)

    n_cnt, n_mb = folder_info(NATIVE_RUNS_DIR)
    return {"native_files": n_cnt, "native_mb": n_mb}
