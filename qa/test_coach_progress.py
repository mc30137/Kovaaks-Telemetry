"""复盘进度回归，仅使用临时账本和合成对局。"""
import json
import sys
import tempfile
import unittest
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


if __name__ == "__main__":
    unittest.main()
