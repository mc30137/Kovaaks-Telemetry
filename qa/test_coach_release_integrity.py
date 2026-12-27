"""发布回归：用临时工作区从用户的 CLI 入口核验历史、交付与计数来源。"""
import gzip
import io
import json
import os
import sys
import tempfile
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "assets/ai_coach_template"))
import ac_brief as coach

START = 1_700_000_000_000


class CoachReleaseTests(unittest.TestCase):
    def setUp(self):
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        self.root = Path(self.stack.enter_context(tempfile.TemporaryDirectory()))
        self.export = self.root / "exported_sessions"
        self.export.mkdir()
        self.stack.enter_context(patch.multiple(coach, BASE_DIR=str(self.root),
            STATE_FILE=str(self.root / ".state.json"), COACH_STATE_FILE=str(self.root / "coach_state.json")))
        self.stack.enter_context(patch.object(coach, "_route3_session_dirs", return_value=[str(self.export)]))

    def report(self, file, ts, u=0.1, counts=None, summary=None):
        data = {"schema_version": "1.0.0", "session_meta": {
            "scenario_name": "Pasu", "timestamp_utc": ts, "integrity_check":
                counts if counts is not None else {"telemetry_shots_fired": 100, "telemetry_shots_hit": 80}},
            "accuracy_heatmap": {"coordinate_system": "view_aligned_target_plane_normalized_uv",
                                 "hit_centroid": {"u": u, "v": 0.1}},
            "overall_summary": summary or {}}
        (self.export / file).write_text(json.dumps(data), encoding="utf-8")
        return data

    def cli(self, *args):
        with patch.object(sys, "argv", ["ac_brief.py", *args]), redirect_stdout(io.StringIO()) as out:
            code = coach.main()
        return code, out.getvalue()

    def test_only_twenty_preceding_timestamped_peers(self):
        target = self.report("target.json", START, 0.35)
        for i in range(20):
            self.report(f"future{i}.json", START + (i+1)*1000, 0.73)
        self.report("same.json", "2023-11-14T22:13:20Z", 0.75)
        self.report("bad.json", "?", 0.99)
        os.utime(self.export / "bad.json", (1, 1))
        self.assertEqual(coach._route3_peer_stats(target)["count"], 0)
        for i in range(24):
            self.report(f"prior{i}.json", START - (i+1)*1000, 0.24 if i < 20 else 0.94)
        peer = coach._route3_peer_stats(target)
        self.assertEqual((peer["count"], peer["hit_u"]), (20, 0.24))
        target["session_meta"]["timestamp_utc"] = None
        self.assertEqual(coach._route3_peer_stats(target)["count"], 0)

    def test_missing_official_vs_measured_zero_at_exported_cli(self):
        expected = [
            ({"telemetry_shots_fired": 100, "telemetry_shots_hit": 80},
             "遥测命中", "80/100", "80%", None),
            ({"official_shots_fired": 100, "official_shots_hit": 0,
              "telemetry_shots_fired": 100, "telemetry_shots_hit": 0},
             "官方命中", "0/100", "0%", None),
            ({"official_shots_fired": 0, "official_shots_hit": 0, "perf_file_matched": False,
              "telemetry_shots_fired": 100, "telemetry_shots_hit": 80},
             "遥测命中", "80/100", "80%", None),
            ({"official_shots_fired": 0, "official_shots_hit": 0, "perf_file_matched": True,
              "telemetry_shots_fired": 0, "telemetry_shots_hit": 0},
             "官方命中", "0/0", "无开火", None),
            ({}, "命中", "—", "", "0/0"),
        ]
        for counts, label, fraction, ratio, absent in expected:
            with self.subTest(counts=counts):
                self.report("one.json", START, counts=counts, summary={"accuracy_pct": 37})
                code, text = self.cli("--exported", "--no-mark", "--compact")
                self.assertEqual(code, 0)
                header = next(s for s in text.splitlines() if "分数" in s)
                self.assertIn(label, header)
                self.assertIn(fraction, header)
                self.assertIn(ratio, header)
                self.assertNotIn("37%", header)
                self.assertNotIn("击杀 `0`", header)
                if absent:
                    self.assertNotIn(absent, header)

    def native_run(self, cache_path):
        # 保留真实发现、简报渲染、两套账本；只隔离机器特有的数据目录和场景探测。
        native = self.root / "native"
        native.mkdir()
        (native / "round.krun.gz").write_bytes(gzip.compress(json.dumps({
            "scenario": "Pasu", "window_start_epoch_ms": START, "duration_ms": 10000}).encode()))
        real_cache = coach.sources.CacheIndex
        self.stack.enter_context(patch.multiple(coach.sources, NATIVE_RUNS_DIR=str(native),
            AC_ROOT=str(self.root / "absent"), REFLEKS_RUNS_DIR=str(self.root / "absent"),
            KOVAAK_STATS_DIR=str(self.root / "absent"), KOVAAK_PERF_DIR=str(self.root / "absent"),
            CacheIndex=lambda: real_cache(str(cache_path))))
        self.stack.enter_context(patch.object(coach.sce_parser, "get_scenario_physics", return_value=None))

    def test_new_out_failure_preserves_both_ledgers_then_plain_retry_delivers(self):
        self.native_run(self.root / "cache" / "index.json")
        self.report("round.json", START)
        target = self.root / "not-yet" / "brief.md"
        try:
            code, _ = self.cli("--new", "--out", str(target))
        except OSError:
            code = 1
        self.assertNotEqual(code, 0)
        self.assertFalse(coach.read_state().get("history_keys"))
        self.assertFalse(coach.read_coach_state()["analyzed"])
        target.parent.mkdir()
        self.assertEqual(self.cli("--new", "--out", str(target))[0], 0)
        self.assertIn("Pasu", target.read_text(encoding="utf-8"))
        self.assertEqual(len(coach.read_state()["history_keys"]), 1)
        self.assertEqual(len(coach.read_coach_state()["analyzed"]), 1)
        self.assertIn("没有新的", self.cli("--new")[1])

    def test_exported_requested_sink_failure_leaves_pending(self):
        self.report("exported.json", START)
        target = self.root / "not-yet" / "brief.md"
        try:
            code, _ = self.cli("--exported", "--out", str(target))
        except OSError:
            code = 1
        self.assertNotEqual(code, 0)
        self.assertFalse(coach.read_coach_state()["analyzed"])
        self.assertFalse(coach.read_state().get("route3_reviewed_starts"))
        target.parent.mkdir()
        self.assertEqual(self.cli("--exported", "--out", str(target))[0], 0)
        self.assertIn("Pasu", target.read_text(encoding="utf-8"))
        self.assertEqual(len(coach.read_coach_state()["analyzed"]), 1)

    def test_clipboard_failure_does_not_consume_exported_brief(self):
        self.report("exported.json", START)
        with patch.object(coach.subprocess, "run", side_effect=OSError("clipboard unavailable")):
            code, _ = self.cli("--exported", "--clip")
        self.assertNotEqual(code, 0)
        self.assertFalse(coach.read_coach_state()["analyzed"])


    def test_concurrent_cache_writers_publish_separate_complete_files(self):
        # 强制两个写者在 replace 前相遇，确定性复现共用 .tmp 被抢先改名。
        cache_path = self.root / "cache_index.json"
        first = coach.sources.CacheIndex(str(cache_path))
        second = coach.sources.CacheIndex(str(cache_path))
        first.entries = {"a": {"v": 123}}
        second.entries = {"b": {"v": 456}}
        wait = threading.Barrier(2)
        real_replace = os.replace
        def sync_replace(src, dst):
            wait.wait(5)
            return real_replace(src, dst)
        with patch.object(os, "replace", side_effect=sync_replace), ThreadPoolExecutor(2) as pool:
            outcomes = [pool.submit(writer.save) for writer in (first, second)]
            for outcome in outcomes:
                outcome.result(timeout=8)
        self.assertIn(json.loads(cache_path.read_text(encoding="utf-8"))["entries"],
                      [first.entries, second.entries])
        self.assertFalse(first.dirty or second.dirty)
        self.assertFalse(list(self.root.glob("*.tmp")))

    def test_cache_unavailable_does_not_undo_successful_cli_delivery(self):
        # 已存在的同名目录会让 Windows / POSIX 都拒绝 replace，不需改权限。
        bad_cache = self.root / "cache_index.json"
        bad_cache.mkdir()
        self.native_run(bad_cache)
        output = self.root / "brief.md"
        with redirect_stderr(io.StringIO()) as err:
            code, _ = self.cli("--new", "--out", str(output))
        self.assertEqual(code, 0)
        self.assertIn("缓存", err.getvalue())
        self.assertIn("Pasu", output.read_text(encoding="utf-8"))
        self.assertEqual(len(coach.read_state()["history_keys"]), 1)

    def test_replace_failure_preserves_previous_output_and_pending_key(self):
        self.report("round.json", START)
        output = self.root / "saved.md"
        output.write_bytes(b"previous complete brief")
        with patch.object(os, "replace", side_effect=PermissionError("output is in use")):
            code, _ = self.cli("--exported", "--out", str(output))
        self.assertNotEqual(code, 0)
        self.assertEqual(output.read_bytes(), b"previous complete brief")
        self.assertFalse(list(self.root.glob("*.tmp")))
        self.assertFalse(coach.read_coach_state()["analyzed"])
        self.assertEqual(self.cli("--exported", "--out", str(output))[0], 0)
        self.assertIn("Pasu", output.read_text(encoding="utf-8"))
