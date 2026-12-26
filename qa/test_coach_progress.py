"""复盘进度回归，仅使用临时账本和合成对局。"""
import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "assets" / "ai_coach_template"))
import ac_brief as coach


class ProgressTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        state = patch.object(coach, "STATE_FILE", str(Path(temp.name) / ".state.json"))
        state.start()
        self.addCleanup(state.stop)
        self.runs = [dict(run_key=k, scenario=k, window_start_epoch_ms=1000 * i)
                     for i, k in enumerate("ABC", 1)]
        coach.save_state({"last_analyzed_ts": 1000})

    def pending(self):
        st = coach.read_state()
        return [r["run_key"] for r in coach.pending_runs(self.runs, st, st["last_analyzed_ts"])]

    def test_cli_new_revisits_gap(self):
        with patch.object(coach.sources, "CacheIndex"), \
             patch.object(coach.sources, "index_ac_analyses", return_value={}), \
             patch.object(coach.sources, "discover_unified_runs", return_value=self.runs), \
             patch.object(coach, "build_unified_brief", return_value="brief") as brief, \
             patch.object(sys, "argv", ["ac_brief.py", "--new"]), patch("builtins.print"):
            for key in ["C", "B"]:
                self.assertEqual(coach.main(), 0)
                self.assertEqual(brief.call_args.args[0]["run_key"], key)
            self.assertEqual(self.pending(), [])

    def test_exported_marks_only_matching_scenario(self):
        root = Path(coach.STATE_FILE).parent
        exported = root / "exported_sessions" / "2026-12-12"
        exported.mkdir(parents=True)
        data = {"session_meta": {"scenario_name": "C", "timestamp_utc": 3}}
        (exported / "c.json").write_text(json.dumps(data), encoding="utf-8")
        with patch.object(coach, "BASE_DIR", str(root)), \
             patch.object(coach, "COACH_STATE_FILE", str(root / "state" / "coach_state.json")), \
             patch.object(coach, "_render_route3_telemetry_section", return_value=[]), \
             patch("builtins.print"):
            coach.cmd_exported_brief(no_mark=True)
            self.assertEqual(self.pending(), ["B", "C"])
            coach.cmd_exported_brief()
            self.assertEqual(self.pending(), ["B"])
            self.assertIn("2026-12-12/c.json", coach.read_coach_state()["analyzed"])

    def test_legacy_ledger_survives_marking_and_keeps_summary(self):
        root = Path(coach.STATE_FILE).parent
        ledger = root / "coach_state.json"
        old = {
            "analyzed": [" a\\run.json ", {"file_name": "b.json", "summary": "old"}],
            "analyzed_files": ["a/run.json", "c.json"],
            "active_prescription": {"playlist_name": "original"},
            "exported": ["a/run.json"],
        }
        ledger.write_text(json.dumps(old), encoding="utf-8-sig")
        with patch.object(coach, "BASE_DIR", str(root)), patch.object(coach, "COACH_STATE_FILE", str(ledger)):
            self.assertEqual(coach.mark_coach_state_analyzed(["b.json", "d.json"], sync_runs=False), (1, 4))
        saved = json.loads(ledger.read_text(encoding="utf-8"))
        self.assertEqual(set(saved["analyzed"]), {"a/run.json", "b.json", "c.json", "d.json"})
        self.assertEqual(saved["analyzed"]["b.json"]["summary"], "old")
        self.assertEqual(saved["active_prescription"], old["active_prescription"])
        self.assertEqual(saved["exported"], old["exported"])

    def test_ledger_legacy_string_and_boolean_records(self):
        root = Path(coach.STATE_FILE).parent
        ledger = root / "coach_state.json"
        old = {"analyzed": {"a": "keep", "b": False, "c": True, "d": {"note": "extra"}}}
        ledger.write_text(json.dumps(old), encoding="utf-8")
        with patch.object(coach, "BASE_DIR", str(root)), patch.object(coach, "COACH_STATE_FILE", str(ledger)):
            self.assertEqual(coach.mark_coach_state_analyzed(["a", "d"], sync_runs=False), (0, 3))
        saved = json.loads(ledger.read_text(encoding="utf-8"))
        self.assertEqual(saved["analyzed"]["a"]["summary"], "keep")
        self.assertEqual(saved["analyzed"]["d"]["note"], "extra")
        self.assertEqual(set(saved["analyzed"]), {"a", "c", "d"})

    def test_unreadable_ledger_is_not_replaced(self):
        root = Path(coach.STATE_FILE).parent
        ledger = root / "coach_state.json"
        with patch.object(coach, "BASE_DIR", str(root)), patch.object(coach, "COACH_STATE_FILE", str(ledger)):
            for raw in (b"{", b"[]", b'{"analyzed": [1]}', b'{"analyzed": "broken"}', b"\xff"):
                with self.subTest(raw=raw):
                    ledger.write_bytes(raw)
                    with self.assertRaises(ValueError):
                        coach.mark_coach_state_analyzed(["d.json"], sync_runs=False)
                    self.assertEqual(ledger.read_bytes(), raw)

    def test_out_of_order(self):
        coach.mark_analyzed_state(["C"], 3000)
        self.assertEqual(self.pending(), ["B"])
        coach.mark_analyzed_state(["B"], 2000)
        self.assertEqual(self.pending(), [])
        self.assertEqual(coach.read_state()["last_analyzed_ts"], 3000)

    def test_exported_scenario_does_not_hide_others(self):
        coach.mark_analyzed_state(run_ts=3200, route3_starts=[(" c ", 3200)])
        self.assertEqual(self.pending(), ["B"])

    def test_more_than_200_runs(self):
        coach.mark_analyzed_state(["C"] + [str(i) for i in range(250)], 5000)
        self.assertEqual(self.pending(), ["B"])

    def test_first_review_without_legacy_progress(self):
        coach.save_state({})
        coach.mark_analyzed_state(["C"], 3000)
        self.assertEqual(self.pending(), ["A", "B"])

    def test_pending_closed_windows_match_full_scan_in_input_order(self):
        times = [94001, 14000, 30000, 46000, 30000, 54000, 66000, 85999, 500, 100]
        runs = [dict(run_key=str(i), scenario=" S ", window_start_epoch_ms=t)
                for i, t in enumerate(times)]
        runs.append(dict(run_key="other", scenario="T", window_start_epoch_ms=14000))
        starts = [10000, 30000, 50000, 70000, 90000, 10000, 4100]
        state = {"route3_reviewed_starts": {"s": starts, "absent": [1]},
                 "legacy_analyzed_through_ms": 100, "history_keys": ["3"]}
        done = set(state["history_keys"])
        for start in starts:
            candidates = [r for r in runs if r["scenario"].strip().lower() == "s"
                          and abs(r["window_start_epoch_ms"] - start) <= 4000]
            if len(candidates) == 1:
                done.add(candidates[0]["run_key"])
        expected = [r for r in runs if r["window_start_epoch_ms"] > 100 and r["run_key"] not in done]
        original = list(runs)
        self.assertEqual(coach.pending_runs(runs, state, 999999), expected)
        self.assertEqual(runs, original)

    def test_route3_index_requires_both_directions_and_preserves_legacy_keys(self):
        root, folder, _, runs, keys = self._make_r3_fixture()
        target = dict(runs[1])  # 缺帧局，目标可为值相等的副本
        target["window_start_epoch_ms"] += 4000
        all_runs = [dict(target), runs[0]]

        def unmarked(ledger=()):
            return coach._find_unmarked_route3_keys_for_runs([target], all_runs, set(ledger))

        with patch.object(coach, "_route3_session_dirs", return_value=[str(root / "sessions")]):
            self.assertEqual(unmarked(), [keys[1]])
            self.assertEqual(unmarked(["r2.json"]), [])
            self.assertEqual(unmarked(["2026-12-24/r2.json"]), [keys[1]])
            all_runs.append(dict(target, run_key="unreviewed"))
            self.assertEqual(unmarked(), [])  # 未复盘局也参与歧义判定
            all_runs.pop()
            all_runs[0]["source"] = "different"
            self.assertEqual(unmarked(), [])
            all_runs[0] = dict(target)
            other_day = folder.parent / "2026-12-24"
            other_day.mkdir()
            (other_day / "r2.json").write_bytes((folder / "r2.json").read_bytes())
            self.assertEqual(unmarked(), [])  # 两天的同名报告不能合成一个键

    def _make_r3_fixture(self):
        root = Path(coach.STATE_FILE).parent
        sessions_dir = root / "sessions" / "2026-12-25"
        sessions_dir.mkdir(parents=True, exist_ok=True)
        ledger = root / "state" / "coach_state.json"
        ledger.parent.mkdir(parents=True, exist_ok=True)
        r1_ts = 1_798_173_692_000
        r2_ts = 1_798_174_016_000
        runs = [
            dict(run_key="2026-12-25T12:41:32|s", scenario="S", source="kovaak_csv",
                 domain="flicking", has_trace=False, seq_id=1, completed_at_local="2026-12-25 12:41",
                 window_start_epoch_ms=r1_ts),
            dict(run_key="2026-12-25T12:46:56|s", scenario="S", source="kovaak_csv",
                 domain="flicking", has_trace=False, seq_id=2, completed_at_local="2026-12-25 12:46",
                 window_start_epoch_ms=r2_ts),
        ]
        (sessions_dir / "r1.json").write_text(json.dumps({
            "schema_version": "1.0.0",
            "session_meta": {"scenario_name": "S", "timestamp_utc": r1_ts, "integrity_check": {}},
        }), encoding="utf-8")
        (sessions_dir / "r2.json").write_text(json.dumps({
            "schema_version": "1.0.0",
            "session_meta": {"scenario_name": "S", "timestamp_utc": r2_ts,
                             "integrity_check": {"incomplete_frame_data": True}},
        }), encoding="utf-8")
        return root, sessions_dir, ledger, runs, ["2026-12-25/r1.json", "2026-12-25/r2.json"]

    def test_mark_run_keys_warns_unmarked_route3_without_auto_marking(self):
        root, sessions_dir, ledger, runs, skeys = self._make_r3_fixture()
        out = io.StringIO()
        with patch.object(coach, "BASE_DIR", str(root)), \
             patch.object(coach, "COACH_STATE_FILE", str(ledger)), \
             patch.object(coach, "_route3_session_dirs", return_value=[str(sessions_dir.parent)]), \
             patch.object(coach.sources, "CacheIndex"), \
             patch.object(coach.sources, "index_ac_analyses", return_value={}), \
             patch.object(coach.sources, "discover_unified_runs", return_value=runs), \
             patch.object(sys, "argv", ["ac_brief.py", "--mark-run-keys", runs[0]["run_key"], runs[1]["run_key"]]), \
             redirect_stdout(out):
            self.assertEqual(coach.main(), 0)
        st = coach.read_state()
        self.assertIn(runs[0]["run_key"], st["history_keys"])
        self.assertIn(runs[1]["run_key"], st["history_keys"])
        self.assertFalse(ledger.exists())
        text = out.getvalue()
        for skey in skeys:
            self.assertIn(skey, text)
        self.assertIn("--mark-analyzed", text)

    def test_mark_run_keys_and_mark_analyzed_together_and_fail_fast(self):
        root, sessions_dir, ledger, runs, skeys = self._make_r3_fixture()
        before_state = Path(coach.STATE_FILE).read_bytes()
        with patch.object(coach, "BASE_DIR", str(root)), \
             patch.object(coach, "COACH_STATE_FILE", str(ledger)), \
             patch.object(coach, "_route3_session_dirs", return_value=[str(sessions_dir.parent)]), \
             patch.object(coach.sources, "CacheIndex"), \
             patch.object(coach.sources, "index_ac_analyses", return_value={}), \
             patch.object(coach.sources, "discover_unified_runs", return_value=runs), \
             patch.object(sys, "argv", [
                 "ac_brief.py", "--mark-run-keys", "missing|run",
                 "--mark-analyzed", skeys[0], "--summary", "should not write",
             ]):
            with self.assertRaises(ValueError):
                coach.main()
        self.assertEqual(Path(coach.STATE_FILE).read_bytes(), before_state)
        self.assertFalse(ledger.exists())

        out = io.StringIO()
        with patch.object(coach, "BASE_DIR", str(root)), \
             patch.object(coach, "COACH_STATE_FILE", str(ledger)), \
             patch.object(coach, "_route3_session_dirs", return_value=[str(sessions_dir.parent)]), \
             patch.object(coach.sources, "CacheIndex"), \
             patch.object(coach.sources, "index_ac_analyses", return_value={}), \
             patch.object(coach.sources, "discover_unified_runs", return_value=runs), \
             patch.object(sys, "argv", [
                 "ac_brief.py", "--mark-run-keys", runs[0]["run_key"], runs[1]["run_key"],
                 "--mark-analyzed", skeys[0], skeys[1], "--summary", "联合回写摘要",
             ]), \
             redirect_stdout(out):
            self.assertEqual(coach.main(), 0)
        st = coach.read_state()
        self.assertIn(runs[0]["run_key"], st["history_keys"])
        self.assertIn(runs[1]["run_key"], st["history_keys"])
        saved_coach = json.loads(ledger.read_text(encoding="utf-8"))
        for skey in skeys:
            self.assertEqual(saved_coach["analyzed"][skey]["summary"], "联合回写摘要")
        text = out.getvalue()
        self.assertNotIn("尚未标记", text)
        self.assertIn("均已在 state/coach_state.json 标记", text)

    def test_status_reports_unmarked_exported_and_split_ledger(self):
        root, sessions_dir, ledger, runs, skeys = self._make_r3_fixture()
        exported_dir = root / "exported_sessions" / "2026-12-24"
        exported_dir.mkdir(parents=True)
        (exported_dir / "exp1.json").write_text(json.dumps({
            "schema_version": "1.0.0",
            "session_meta": {"scenario_name": "E", "timestamp_utc": 1_798_087_200_000},
        }), encoding="utf-8")
        (root / "exported_sessions" / "manifest.json").write_text(json.dumps({
            "schema_version": 1,
            "sessions": [{"session_key": "2026-12-24/exp1.json",
                          "exported_rel_path": "exported_sessions/2026-12-24/exp1.json"}],
        }), encoding="utf-8")
        coach.save_state({
            "last_analyzed_ts": runs[-1]["window_start_epoch_ms"],
            "legacy_analyzed_through_ms": runs[-1]["window_start_epoch_ms"],
            "history_keys": [r["run_key"] for r in runs],
        })
        fake_recorder = {"running": False, "pid": None, "autostart": False,
                         "kovaak_running": False, "native_count": 0, "native_mb": 0.0}
        # 这里只验证双账本状态；保留 Windows 原有导入检查，在无 Win32 的主机替换设备端点。
        from types import SimpleNamespace
        recorder_status = (patch("recorder.get_recorder_status", return_value=fake_recorder)
                           if sys.platform == "win32" else
                           patch.dict(sys.modules, {"recorder": SimpleNamespace(
                               get_recorder_status=lambda: fake_recorder)}))
        with patch.object(coach, "BASE_DIR", str(root)), \
             patch.object(coach, "COACH_STATE_FILE", str(ledger)), \
             patch.object(coach, "_route3_session_dirs",
                          return_value=[str(root / "exported_sessions"), str(sessions_dir.parent)]), \
             recorder_status:
            out = io.StringIO()
            with redirect_stdout(out):
                self.assertEqual(coach.cmd_status(runs, {}), 0)
            text = out.getvalue()
            self.assertIn("2026-12-24/exp1.json", text)
            self.assertIn("账本不一致", text)
            self.assertIn(skeys[0], text)
            self.assertIn(skeys[1], text)
            self.assertNotIn("双账本一致", text)

            coach.mark_coach_state_analyzed(["2026-12-24/exp1.json", *skeys], sync_runs=False)
            out_ok = io.StringIO()
            with redirect_stdout(out_ok):
                self.assertEqual(coach.cmd_status(runs, {}), 0)
            self.assertIn("双账本一致", out_ok.getvalue())


if __name__ == "__main__":
    unittest.main()
