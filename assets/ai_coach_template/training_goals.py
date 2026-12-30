"""AI 教练声明式目标管理。Rust 桌面引擎是唯一判定器；本工具不读取原始轨迹、不执行提交代码。"""
import argparse
from contextlib import ExitStack
import json
import math
from pathlib import Path
import sys
import time
import uuid

from coach_document_io import _coach_state_write_lock, _stage_json, read_json

FILE = "state/training_goals.json"
MAX_ACTIVE = 32
MAX_WINDOW = 100
MAX_REQUIRED = 10_000
MAX_EPOCH = 253402300799999
MAX_SCORE = 3.4028234663852886e38
STATUSES = {"active", "completed", "cancelled", "archived", "superseded"}
METRICS = {"score", "accuracy_pct"}
OPS = {"gt", "ge", "lt", "le"}
KINDS = {"count", "consecutive", "rolling_mean", "rolling_count"}


def capabilities():
    return {
        "schema_version": 1,
        "metrics": {
            "score": {"unit": "official points", "availability": "matched official perf score"},
            "accuracy_pct": {"unit": "%", "availability": "100 * official_hits / official_fired, valid positive denominator"},
        },
        "operators": {"gt": ">", "ge": ">=", "lt": "<", "le": "<="},
        "rules": {
            "count": {"required": "1..10000", "any_of": "[] counts eligible runs; otherwise matching runs"},
            "consecutive": {"required": "1..10000", "any_of": "nonempty; failed/missing or proven invalid targeted runs reset"},
            "rolling_mean": {"window": "1..100", "required": 1, "any_of": "conditions applied to per-metric equal-run mean, full window required"},
            "rolling_count": {"window": "1..100", "required": "1..window", "any_of": "at least required qualifying runs in full window"},
        },
        "condition_groups": "any_of = outer OR / inner AND; up to 8 groups of up to 8 conditions; no executable code",
        "scenarios": "1..8 exact trimmed case-insensitive names; unrelated and synthetic runs do not affect streak/windows; raw score scales can differ across scenarios, prefer a single scenario for score thresholds/means",
        "eligibility": "official positive shots, valid hit bounds, reconciled telemetry, verified positive duration; no pause, empty, synthetic, backfill, incomplete or future runs",
        "timestamp": "report timestamp, UTC epoch milliseconds; start inclusive (creation default); end inclusive if specified; unknown timestamp excluded, conflicting simultaneous evidence excluded; exact duplicate once",
        "missing": "no zero substitution; missing metric cannot satisfy a condition; rolling mean needs all N values per compared metric; missing eligible run occupies window; unrelated/invalid runs do not enter rolling window",
        "history": "explicit start_at_ms allows historical matches; status completed freezes earliest qualifying prefix; modify active goal creates new revision with default new start, retains old definition/progress; cancel/archive retain data",
        "deadline": "after deadline no later runs count; previously recorded in-range runs can still be evaluated",
        "source": "desktop Rust evaluator writes progress when app is idle and after history refresh; no AI required, queries show last evaluation or pending",
        "limits": {"active_goals": MAX_ACTIVE, "window": MAX_WINDOW, "required": MAX_REQUIRED},
        "example": {
            "name": "Pasu: 3 consecutive high-quality rounds",
            "reason": "Stabilize score without sacrificing accuracy",
            "action_cue": "Confirm then click",
            "scenarios": ["Pasu"],
            "rule": {"kind": "consecutive", "required": 3, "any_of": [[
                {"metric": "score", "op": "gt", "threshold": 1100},
                {"metric": "accuracy_pct", "op": "ge", "threshold": 85},
            ]]},
        },
    }


def _object(value, required, optional=(), label="object"):
    if not isinstance(value, dict) or set(value) - set(required) - set(optional) or set(required) - set(value):
        raise ValueError(f"Invalid {label}: missing or unknown fields")
    return value


def _integer(value, minimum, maximum, label):
    if type(value) is not int or not minimum <= value <= maximum:
        raise ValueError(f"Invalid {label}: expected integer {minimum}..{maximum}")
    return value


def _string(value, limit, label, nonempty=False):
    if not isinstance(value, str) or len(value) > limit or (nonempty and not value.strip()):
        raise ValueError(f"Invalid {label}: expected text up to {limit} characters")
    return value


def _numeric(value, low, high, label):
    if type(value) not in (int, float) or not low <= value <= high or not math.isfinite(value):
        raise ValueError(f"Invalid {label}: not a finite in-range number")
    return value


def _epoch(value, label):
    return _integer(value, 1, MAX_EPOCH, label)


def _definition(definition, now=None):
    d = dict(_object(definition, ("name", "scenarios", "rule"),
                     ("reason", "action_cue", "start_at_ms", "end_at_ms"), "definition"))
    _string(d["name"], 120, "name", True)
    for key, limit in (("reason", 1000), ("action_cue", 300)):
        _string(d.setdefault(key, ""), limit, key)
    s = d["scenarios"]
    if not isinstance(s, list) or not 1 <= len(s) <= 8:
        raise ValueError("Expected 1..8 scenario names")
    for name in s:
        _string(name, 256, "scenario", True)
    if len({name.strip().lower() for name in s}) != len(s):
        raise ValueError("Duplicate scenario names")
    if now is not None:
        d.setdefault("start_at_ms", now)
    start = _epoch(d.get("start_at_ms"), "start_at_ms")
    if d.get("end_at_ms") is not None and _epoch(d["end_at_ms"], "end_at_ms") < start:
        raise ValueError("Deadline precedes start")
    r = dict(_object(d["rule"], ("kind", "required"), ("window", "any_of"), "rule"))
    kind = r["kind"]
    if kind not in KINDS:
        raise ValueError("Unsupported rule kind")
    required = _integer(r["required"], 1, MAX_REQUIRED, "required")
    window = r.get("window")
    groups = r.setdefault("any_of", [])
    if not isinstance(groups, list) or len(groups) > 8 or (kind != "count" and not groups):
        raise ValueError("Invalid condition groups")
    for group in groups:
        if not isinstance(group, list) or not 1 <= len(group) <= 8:
            raise ValueError("Each condition group must have 1..8 conditions")
        for condition in group:
            c = _object(condition, ("metric", "op", "threshold"), label="condition")
            if c["metric"] not in METRICS or c["op"] not in OPS:
                raise ValueError("Unsupported metric or operator")
            low, high = (0, 100) if c["metric"] == "accuracy_pct" else (-MAX_SCORE, MAX_SCORE)
            _numeric(c["threshold"], low, high, "threshold")
    if kind in ("count", "consecutive"):
        if window is not None:
            raise ValueError("Non-rolling rule must omit window")
    else:
        _integer(window, 1, MAX_WINDOW, "window")
        if kind == "rolling_mean" and required != 1:
            raise ValueError("rolling_mean required must be 1")
        if kind == "rolling_count" and required > window:
            raise ValueError("required exceeds rolling window")
    d["rule"] = r
    return d


def _progress(value):
    if value is None:
        return
    p = _object(value, ("evaluated_at_ms", "eligible", "excluded", "unknown_time", "missing_metric",
                        "matched", "current", "window_seen", "mean_score", "mean_accuracy_pct",
                        "deadline_passed", "achieved_at_ms", "evidence_key", "evidence_score", "evidence_accuracy_pct"), label="progress")
    _epoch(p["evaluated_at_ms"], "evaluated_at_ms")
    for key in ("eligible", "excluded", "unknown_time", "missing_metric", "matched", "current", "window_seen"):
        _integer(p[key], 0, 2**32 - 1, key)
    for key, low, high in (("mean_score", -MAX_SCORE, MAX_SCORE), ("mean_accuracy_pct", 0, 100),
                           ("evidence_score", -MAX_SCORE, MAX_SCORE), ("evidence_accuracy_pct", 0, 100)):
        if p[key] is not None:
            _numeric(p[key], low, high, key)
    if type(p["deadline_passed"]) is not bool:
        raise ValueError("Invalid deadline status")
    if p["matched"] > p["eligible"] or p["missing_metric"] > p["eligible"] or p["window_seen"] > MAX_WINDOW:
        raise ValueError("Invalid progress counts")
    if p["achieved_at_ms"] is not None:
        _epoch(p["achieved_at_ms"], "achieved_at_ms")
        if p["achieved_at_ms"] > p["evaluated_at_ms"]:
            raise ValueError("Achievement is later than evaluation")
        _string(p["evidence_key"], 4096, "evidence key", True)
    elif any(p[key] is not None for key in ("evidence_key","evidence_score","evidence_accuracy_pct")):
        raise ValueError("Incomplete achievement evidence")


def _validate_ledger(ledger):
    _object(ledger, ("schema_version", "goals"), label="goal ledger")
    _integer(ledger["schema_version"], 1, 1, "schema version")
    if not isinstance(ledger["goals"], list):
        raise ValueError("Invalid goals list")
    ids = set()
    active = set()
    for g in ledger["goals"]:
        _object(g, ("id", "revision", "created_at_ms", "status", "definition"),
                ("progress", "ended_at_ms"), "goal record")
        id_ = g["id"]
        if not isinstance(id_, str) or len(id_) != 32 or any(c not in "0123456789abcdef" for c in id_):
            raise ValueError("Invalid goal ID")
        rev = _integer(g["revision"], 1, 2**32 - 1, "revision")
        if (id_, rev) in ids:
            raise ValueError("Duplicate goal revision")
        ids.add((id_, rev))
        _epoch(g["created_at_ms"], "created_at_ms")
        _definition(g["definition"])
        status = g["status"]
        if status not in STATUSES:
            raise ValueError("Invalid goal status")
        p = g.get("progress")
        _progress(p)
        if status == "active":
            if id_ in active or g.get("ended_at_ms") is not None or (p and p["achieved_at_ms"] is not None):
                raise ValueError("Invalid active goal")
            active.add(id_)
        else:
            _epoch(g.get("ended_at_ms"), "ended_at_ms")
            if status == "completed" and (not p or p["achieved_at_ms"] is None):
                raise ValueError("Completed goal lacks achievement evidence")
    latest = {}
    for g in ledger["goals"]:
        latest[g["id"]] = max(latest.get(g["id"],0),g["revision"])
    if any(g["status"] == "active" and latest[g["id"]] != g["revision"] for g in ledger["goals"]):
        raise ValueError("Active revision is not the latest")
    if len(active) > MAX_ACTIVE:
        raise ValueError("Too many active goals")
    return ledger


def _path(workspace):
    root = Path(workspace).expanduser().resolve()
    marker = root / "state/coach_state.json"
    path = root / FILE
    if marker.resolve() != marker or path.resolve() != path or path.is_symlink():
        raise ValueError("Redirected AI Coach state path")
    if not marker.is_file():
        raise ValueError("AI Coach workspace not initialized. Open Settings and initialize the actual workspace first.")
    return path


def _read(path):
    try:
        with path.open(encoding="utf-8-sig") as stream:
            store = read_json(stream)
    except FileNotFoundError:
        store = {"schema_version": 1, "goals": []}
    return _validate_ledger(store)


def _write(path, ledger):
    _validate_ledger(ledger)
    with ExitStack() as cleanup:
        import os
        os.replace(_stage_json(path, ledger, cleanup), path)


def _now():
    return time.time_ns() // 1_000_000


def _new(definition, now, id_=None, revision=1):
    return dict(id=id_ or uuid.uuid4().hex, revision=revision, created_at_ms=now, status="active",
                definition=_definition(definition, now), progress=None, ended_at_ms=None)


def create(workspace, definition):
    path = _path(workspace)
    with _coach_state_write_lock(path):
        ledger = _read(path)
        goal = _new(definition, _now())
        ledger["goals"].append(goal)
        _write(path, ledger)
        return {"status": "ok", "goal": goal, "evaluation": "pending desktop evaluation"}


def _find_current(ledger, goal_id, expected_revision):
    _integer(expected_revision, 1, 2**32 - 1, "expected_revision")
    rows = [g for g in ledger["goals"] if g["id"] == goal_id]
    if not rows or max(g["revision"] for g in rows) != expected_revision:
        raise ValueError("Goal missing or revision changed; query before retry")
    return next(g for g in rows if g["revision"] == expected_revision)


def modify(workspace, goal_id, expected_revision, definition):
    path = _path(workspace)
    with _coach_state_write_lock(path):
        ledger = _read(path)
        old = _find_current(ledger, goal_id, expected_revision)
        if old["status"] != "active":
            raise ValueError("Only active goals can be revised; create a new goal for a completed/cancelled one")
        now = _now()
        goal = _new(definition, now, old["id"], old["revision"] + 1)
        old.update(status="superseded", ended_at_ms=now)
        ledger["goals"].append(goal)
        _write(path, ledger)
        return {"status": "ok", "goal": goal, "previous_revision": old, "evaluation": "pending desktop evaluation"}


def manage(workspace, goal_id, expected_revision, action):
    path = _path(workspace)
    with _coach_state_write_lock(path):
        ledger = _read(path)
        # Archive a specific past revision, but cancel only the latest active revision.
        if action == "archive":
            _integer(expected_revision, 1, 2**32 - 1, "expected_revision")
            goal = next((g for g in ledger["goals"] if g["id"] == goal_id and g["revision"] == expected_revision), None)
        else:
            goal = _find_current(ledger, goal_id, expected_revision)
        if not goal:
            raise ValueError("Goal revision not found")
        if action == "cancel" and goal["status"] == "active":
            goal.update(status="cancelled", ended_at_ms=_now())
        elif action == "archive" and goal["status"] in ("completed", "cancelled", "superseded"):
            goal["status"] = "archived"
        else:
            raise ValueError("Invalid action for current goal status")
        _write(path, ledger)
        return {"status": "ok", "goal": goal}


def query(workspace, goal_id="", include_history=False, limit=30, offset=0):
    _integer(limit, 1, 100, "limit")
    _integer(offset, 0, 2**32 - 1, "offset")
    ledger = _read(_path(workspace))  # Atomic replacement gives one coherent snapshot; no writes.
    rows = [g for g in reversed(ledger["goals"]) if (not goal_id or g["id"] == goal_id) and
            (include_history or g["status"] in ("active", "completed"))]
    return {"status": "ok", "total": len(rows), "offset": offset, "goals": rows[offset:offset + limit],
            "progress_source": "last persisted desktop evaluation; null is pending, not zero; app may be closed or currently training"}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workspace", default=str(Path(__file__).resolve().parent), help="Actual AI Coach directory")
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("capabilities")
    for name in ("create", "modify"):
        p = sub.add_parser(name)
        p.add_argument("--file", required=True, type=Path, help="Declaration JSON, not executable code")
        if name == "modify":
            p.add_argument("--id", required=True)
            p.add_argument("--revision", required=True, type=int)
    p = sub.add_parser("query")
    p.add_argument("--id", default="")
    p.add_argument("--history", action="store_true")
    p.add_argument("--limit", type=int, default=30)
    p.add_argument("--offset", type=int, default=0)
    for name in ("cancel", "archive"):
        p = sub.add_parser(name)
        p.add_argument("--id", required=True)
        p.add_argument("--revision", required=True, type=int)
    args = parser.parse_args(argv)
    try:
        if args.command == "capabilities":
            result = capabilities()
        elif args.command == "query":
            result = query(args.workspace, args.id, args.history, args.limit, args.offset)
        elif args.command in ("create", "modify"):
            with args.file.open(encoding="utf-8-sig") as stream:
                definition = read_json(stream)
            result = create(args.workspace, definition) if args.command == "create" else modify(args.workspace, args.id, args.revision, definition)
        else:
            result = manage(args.workspace, args.id, args.revision, args.command)
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return 0
    except (OSError, ValueError, TypeError) as exc:
        print(json.dumps({"status": "error", "message": str(exc)}, ensure_ascii=False), file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
