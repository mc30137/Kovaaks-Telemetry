"""AI Coach parser boundaries. All input, output and failure injection are local to fixtures."""
import gzip
import io
import json
import os
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from contextlib import ExitStack, redirect_stderr, redirect_stdout
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "assets/ai_coach_template"), str(ROOT)]
import ac_brief as coach
import coach_document_io as documents
import kovaaks_mcp_server as mcp
import perf_parser as pp
import sce_parser
import sources
import training_goals


def report():
    return {"schema_version": "1.0.0",
            "session_meta": {"scenario_name": "Test", "timestamp_utc": 1700000000000,
                             "duration_sec": 60, "integrity_check": {"telemetry_shots_fired": 10}},
            "accuracy_heatmap": {"coordinate_system": "view_aligned_target_plane_normalized_uv"}}


class CoachBoundaryTests(unittest.TestCase):
    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        self.root = Path(stack.enter_context(tempfile.TemporaryDirectory())).resolve()
        self.ledger = self.root / "state/coach_state.json"
        self.ledger.parent.mkdir()
        self.ledger.write_bytes(b'{"analyzed":{}}\r\n')
        self.exports = self.root / "exported_sessions"
        self.exports.mkdir()
        stack.enter_context(patch.object(mcp, "project_root", return_value=self.root))
        stack.enter_context(patch.multiple(coach, BASE_DIR=str(self.root), ROOT=str(self.root),
                                          COACH_STATE_FILE=str(self.ledger), STATE_FILE=str(self.root / ".state.json")))
        stack.enter_context(patch.object(coach, "_route3_session_dirs", return_value=[str(self.exports)]))

    def test_bom_and_invalid_json_on_read_and_update(self):
        self.ledger.write_text(json.dumps(report()), encoding="utf-8-sig")
        self.assertEqual(documents.load_json(self.ledger), report())
        self.assertEqual(mcp.read_telemetry_data(str(self.ledger))["status"], "ok")
        for bad in (b'{"x":', b'{"x":"\xff"}', b'{"x":NaN}', b'{"x":Infinity}',
                    b'{"x":-Infinity}', b'{"x":1e999}', b"[" * 3000 + b"]" * 3000):
            with self.subTest(prefix=bad[:24]):
                self.ledger.write_bytes(bad)
                self.assertIsNone(documents.load_json(self.ledger))
                self.assertEqual(mcp.read_telemetry_data(str(self.ledger))["status"], "error")
                with self.assertRaises(ValueError):
                    coach.mark_coach_state_analyzed(["a.json"], sync_runs=False)
                self.assertEqual(self.ledger.read_bytes(), bad)
        with self.assertRaises(ValueError), ExitStack() as cleanup:
            documents._stage_json(self.ledger, {"value": float("nan")}, cleanup)
        self.assertFalse(list(self.root.rglob("*.tmp")))

    def test_invalid_report_never_counts_or_consumes_progress(self):
        good = report()
        (self.exports / "good.json").write_text(json.dumps(good), encoding="utf-8-sig")
        for i, meta in enumerate(([1], {"duration_sec": -1}, {"scenario_hash": []},
                                  {"integrity_check": "broken"},
                                  {"integrity_check": {"telemetry_shots_fired": True}},
                                  {"integrity_check": {"telemetry_shots_fired": 10, "telemetry_shots_hit": -1}})):
            data = report()
            data["session_meta"] = meta
            path = self.exports / f"bad{i}.json"
            path.write_text(json.dumps(data), encoding="utf-8")
            self.assertFalse(coach._route3_is_valid_3d(data))
            self.assertEqual(mcp.read_telemetry_data(str(path))["status"], "error")
        broken = report()
        broken["session_meta"].update(scenario_name="Bad", timestamp_utc=1700000100000)
        broken["smoothness_and_mechanics"] = {"avg_angular_velocity_deg_s": "bad"}
        (self.exports / "bad-speed.json").write_text(json.dumps(broken), encoding="utf-8")
        with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
            self.assertEqual(coach.cmd_exported_brief(compact=True), 0)
        self.assertEqual([Path(k).name for k in coach.read_coach_state()["analyzed"]], ["good.json"])
        self.assertEqual(coach.read_state()["route3_reviewed_starts"], {"test": [1700000000000]})

    def test_sensitivity_rejects_non_observations(self):
        self.assertIsNone(coach._tracking_gain({"applicable": True, "velocity_gain_mean": float("inf")}))
        self.assertIsNone(coach._tracking_gain({"applicable": True, "velocity_gain_mean": 0,
                                               "velocity_gain_p25_p75": [False, float("nan")]}))
        self.assertEqual(coach._landing_gain_medians({"shot_events": [
            None, {"flick_angle_deg": True, "landing_ratio": 1},
            {"flick_angle_deg": 10**400, "landing_ratio": 2},
            {"flick_angle_deg": 4, "landing_ratio": 1.25}]}), [None, 1.25, None])
        data = report()
        data["session_meta"]["sensitivity"] = {"cm_per_360": 35}
        data["overall_summary"] = {"accuracy_pct": float("nan")}
        self.assertNotIn("nan", coach._build_sensitivity_bucket_comparison_markdown([(1, data)]).lower())

    def test_replay_timing_and_miss_sample_use_same_window(self):
        path = self.root / "bad.replay.json"
        sidecar = {"duration_ms": 20, "replay_version": "1.0.0", "frames": [[10, 0, 0, 0, [], []]] * 2,
                   "events": [{"event_kind": 0, "t_offset_ms": -1}, {"event_kind": False, "t_offset_ms": 3}]}
        self.assertNotIn("Miss#", "\n".join(coach._format_route3_replay_digest_lines(sidecar)))
        for invalid in (-1, True, 4000):
            sidecar["duration_ms"] = invalid
            path.write_text(json.dumps(sidecar), encoding="utf-8")
            self.assertEqual(mcp.read_telemetry_data(str(path), replay_tier="L1")["status"], "error")
            with self.assertRaises(ValueError):
                coach._format_route3_replay_digest_lines(sidecar)

    def test_csv_bom_short_rows_and_nonfinite_facts(self):
        path = self.root / "case Stats.csv"
        path.write_text('Kill #,Timestamp,Bot,Weapon,TTK,Shots,Hits\n1,12:00:01,B,W,1\n'
                        '2,12:00:02,"B,2",W,0.4s,2,1\n\nScenario,Pasu\nHit Count,-1\n'
                        'Score,NaN\nAvg TTK,-2s\nFight Time,Infinity\n', encoding="utf-8-sig")
        data = pp.parse_stats_csv(str(path))
        self.assertEqual([r["bot"] for r in data["kills_rows"]], ["B,2"])
        for field in ("hits", "score", "avg_ttk_s", "fight_time_s"):
            self.assertIsNone(data["facts"][field])
        for bad in (b'Score,1\xff2', b'Score,"10', b"Score,5\nTime Remaining,-1", b"Score,5\nTime Remaining,NaN"):
            path.write_bytes(bad)
            with self.assertRaises(ValueError):
                pp.parse_stats_csv(str(path))
        self.assertIsNone(pp.parse_tod_ms("25:70:90"))

    def test_legacy_stats_do_not_partially_count_a_bad_row(self):
        folder = self.root / "analyses/1"
        folder.mkdir(parents=True)
        path = folder / "stats.txt"
        path.write_text("Kill #,Timestamp,Bot,W,TTK,Shots,Hits,A,B\n1,t,b,w,1,10,NaN,0,0", encoding="utf-8-sig")
        self.assertIsNone(coach._ac_read_stats_txt(1))

    def test_perf_bounds_and_payload_field_identity(self):
        path = self.root / "test.perf"
        for bad in (b"", b"\x80", b"\x08" + b"\xff"*10 + b"\x00", b"\x12\x04\x1a\x00",
                    b"\x12\x04\x1a\x02\x10\x01", b"\x12\x05\x0d" + struct.pack("<f", float("inf")),
                    b"\x12\x07\x1a\x05\x0d" + struct.pack("<f", -1)):
            path.write_bytes(bad)
            with self.assertRaises(ValueError):
                pp.parse_perf_file(str(path))
        path.write_bytes(b"\x12\x08\x1a\x04\x10\x09\x08\x02\x22\x00")
        self.assertEqual([e["count"] for e in pp.parse_perf_file(str(path))["events"]], [2, 0])
        self.assertEqual(pp.perf_per_second_timeline([{"relative_ms": 1, "payload_type": "shotsHit", "count": -1}]), [])
        self.assertEqual(pp.perf_per_second_timeline([], 10**8), [])

    def test_sce_stops_at_map_and_rejects_bad_physics(self):
        path = self.root / "test.sce"
        path.write_bytes(b"\xef\xbb\xbfName=Test\nTimelimit=30\n[Map Data]\n\xff")
        self.assertEqual(sce_parser.parse_sce_file(str(path))["timelimit_s"], 30)
        for bad in (b"", b"Name=Te\xffst", b"Name=X\n[Weapon Prof", b"Timelimit=-1",
                    b"Name=X\n[Weapon Profile]\nTimeBetweenShots=NaN",
                    b"AddedBots=A\n[Character Profile]\nName=A\nMaxHealth=Infinity",
                    b"AddedBots=A\n[Character Profile]\nName=A\nMaxHealth=1e308\n[Weapon Profile]\nDamagePerShot=1e-300"):
            path.write_bytes(bad)
            self.assertIsNone(sce_parser.parse_sce_file(str(path)))

    def test_archive_atomic_failure_preserves_original_and_unrelated_tmp(self):
        path = self.root / "one.krun.gz"
        other = self.root / "one.krun.gz.tmp"
        other.write_bytes(b"another writer")
        pp.write_krun_gz(str(path), {"trace": [[0, 1, 2, 0, 0]]})
        previous = path.read_bytes()
        with patch.object(os, "replace", side_effect=PermissionError()), self.assertRaises(OSError):
            pp.write_krun_gz(str(path), {})
        with self.assertRaises(ValueError):
            pp.write_krun_gz(str(path), {"a": float("inf")})
        self.assertEqual(path.read_bytes(), previous)
        self.assertEqual(other.read_bytes(), b"another writer")
        self.assertEqual(list(self.root.rglob("*.tmp")), [other])
        self.assertEqual(pp.parse_krun_gz(str(path))["records"], [(0., 1, 2, 0)])

    def test_damaged_cache_and_mixed_sources(self):
        cache_path = self.root / "index.json"
        cache_path.write_bytes(b"[1]")
        cache = sources.CacheIndex(str(cache_path))
        for i, data in enumerate(({"duration_ms": -5}, {"stats": {"facts": {"hits": -1}}},
                                  {"stats": {"duration_ms": -1}}, {"stats": {"weapons": [42]}},
                                  {"trace": [[True, 0, 0, 0]]}, {"duration_ms": 800})):
            raw = dict(scenario="X", window_start_epoch_ms=1700000000000, **data)
            (self.root / f"{i}.krun.gz").write_bytes(gzip.compress(json.dumps(raw).encode("utf-8-sig")))
        folder = self.root / "runs/1"
        folder.mkdir(parents=True)
        (folder / "meta.json").write_text('{"window_start_epoch_ms":123,"stats_path":{}}', encoding="utf-8")
        with patch.multiple(sources, AC_ROOT=str(self.root), NATIVE_RUNS_DIR=str(self.root)), redirect_stderr(io.StringIO()):
            for _ in range(2):
                self.assertEqual(sources._scan_ac_runs(cache), [])
                self.assertEqual([r["duration_ms"] for r in sources._scan_native_runs(cache)], [800])
                cache.save()
                cache = sources.CacheIndex(str(cache_path))

    def test_windows_components_and_traversal(self):
        folder = self.root / ("a" * 112) / ("b" * 112) / ("c" * 40)
        folder.mkdir(parents=True)
        path = folder / "test.json"
        path.write_text(json.dumps(report()), encoding="utf-8")
        self.assertGreater(len(str(path)), 260)
        self.assertEqual(mcp.read_telemetry_data(str(path))["status"], "ok")
        self.assertEqual(len(list(coach._iter_route3_reports([str(folder)]))), 1)
        for name in ("Nul.replay.json", "com¹ .replay.json", "LPT2.replay.json", "../out.replay.json",
                     "file:stream.replay.json", "a\0.replay.json", "😀" * 125 + ".replay.json"):
            self.assertFalse(mcp._is_safe_replay_filename(name))
            self.assertFalse(coach._is_safe_replay_sidecar_name(name))
            self.assertEqual(mcp.read_telemetry_data(name)["status"], "error")
        with self.assertRaises(ValueError):
            coach._validate_playlist_name("😀" * 126)
        (self.root / "escape Stats.csv").write_bytes(b"Score,1")
        self.assertEqual(pp.find_matching_kovaak_files("../escape", self.exports, self.exports), (None, None))

    @unittest.skipUnless(os.name == "nt", "Windows junction and case aliases")
    def test_junction_escape_and_case_alias(self):
        import _winapi
        other = self.root / "other"
        other.mkdir()
        (other / "coach_state.json").write_bytes(b"{}")
        (other / "test.json").write_text(json.dumps(report()), encoding="utf-8")
        alias = self.exports / "state"
        _winapi.CreateJunction(str(other), str(alias))
        self.addCleanup(alias.rmdir)
        self.assertEqual(list(coach._iter_route3_reports([str(self.exports)])), [])
        with self.assertRaises(ValueError):
            training_goals.query(self.exports)
        self.assertEqual(mcp.read_telemetry_data("OTHER/TEST.JSON")["status"], "ok")
        with patch.object(mcp, "project_root", return_value=self.exports):
            self.assertEqual(mcp.read_telemetry_data("STATE/TEST.JSON")["status"], "error")

    def test_playlist_commit_failure_restores_both_directories(self):
        a, b = self.root / "a", self.root / "b"
        a.mkdir()
        old = a / "Test.json"
        old.write_bytes(b"original\r\n")
        ledger = self.ledger.read_bytes()
        replace = os.replace

        def fail_ledger(src, dest):
            if Path(dest) == self.ledger:
                self.assertTrue((b / "Test.json").exists())
                raise PermissionError()
            replace(src, dest)

        items = [dict(scenario_name="Test", target_runs=1, target_metric_goal="10", action_cue="test")]
        with patch.object(os, "replace", side_effect=fail_ledger), \
                patch.object(sce_parser, "index_sce_files", return_value={}), self.assertRaises(PermissionError):
            coach.write_kovaaks_playlist_and_prescription("Test", "X", items, coach_dir=str(self.root),
                                                         playlists_dirs=[str(a), str(b)])
        self.assertEqual(old.read_bytes(), b"original\r\n")
        self.assertEqual(self.ledger.read_bytes(), ledger)
        self.assertFalse((b / "Test.json").exists())
        self.assertFalse(list(self.root.rglob("*.tmp")))
