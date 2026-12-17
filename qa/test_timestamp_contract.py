"""跨语言黄金契约：Python 端时间戳解析与回放身份校验回归。"""
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "assets" / "ai_coach_template"), str(ROOT)]
import ac_brief
import kovaaks_mcp_server as mcp

CONTRACTS_DIR = ROOT / "tests" / "fixtures" / "contracts"


def load_fixture(name):
    return json.loads((CONTRACTS_DIR / name).read_text(encoding="utf-8"))


def build_sidecar(sidecar):
    return {
        "replay_version": sidecar["replay_version"],
        "scenario_name": sidecar["scenario_name"],
        "session_start_utc_ms": sidecar["session_start_utc_ms"],
        "duration_ms": sidecar["duration_ms"],
        "base_interval_ms": 8,
        "cam_origin_cm": [0, 0, 0],
        "cam_keys": [[0, [0, 0, 0]]],
        "target_catalog": [],
        "frames": [[8, 0, 0, 0, [], []] for _ in range(sidecar["frame_count"])],
        "events": [],
    }


class TimestampContractTests(unittest.TestCase):
    def test_python_report_timestamp_matches_fixture(self):
        fixture = load_fixture("timestamps_v1.json")
        self.assertEqual(fixture["version"], 1)
        cases = fixture["cases"]
        self.assertGreaterEqual(len(cases), 40)
        self.assertLessEqual(len(cases), 64)
        for case in cases:
            with self.subTest(case_id=case["id"]):
                res = mcp._report_start_ms(case["input"])
                normalized = res if res is not None and res >= 0 else None
                self.assertEqual(normalized, case["report_ms"])

    def test_ac_brief_timestamp_matches_fixture(self):
        for case in load_fixture("timestamps_v1.json")["cases"]:
            with self.subTest(case_id=case["id"]):
                self.assertEqual(
                    ac_brief._route3_ts_to_epoch_ms(case["input"]), case["report_ms"]
                )

    def test_ac_brief_timestamp_rejects_bool(self):
        for value in (True, False):
            with self.subTest(value=value):
                self.assertIsNone(ac_brief._route3_ts_to_epoch_ms(value))

    def test_ac_brief_local_time_iso(self):
        for iso, expected in (
            ("2023-11-14T22:13:20.5Z", "2023-11-15 06:13"),
            ("2023-11-14T22:13:20", "2023-11-15 06:13"),
            (" invalid ", " invalid "),
            ("", "—"),
        ):
            with self.subTest(iso=iso):
                self.assertEqual(ac_brief.local_time_iso(iso), expected)

    def test_replay_identity_matches_fixture(self):
        fixture = load_fixture("replay_identity_v1.json")
        self.assertEqual(fixture["version"], 1)
        cases = fixture["cases"]
        self.assertTrue(cases)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            exports = root / "exported_sessions"
            exports.mkdir()
            with patch.object(mcp, "project_root", return_value=root):
                for index, case in enumerate(cases):
                    with self.subTest(case_id=case["id"]):
                        folder = exports / f"case_{index}"
                        folder.mkdir()
                        report_path = folder / "main.json"
                        report_data = {
                            "schema_version": "1.0.0",
                            "session_meta": {
                                "scenario_name": case["scenario_name"],
                                "timestamp_utc": case["timestamp_utc"],
                            },
                            "replay_file": case["replay_file"],
                        }
                        report_path.write_text(
                            json.dumps(report_data), encoding="utf-8"
                        )

                        replay_file = case["replay_file"]
                        safe_plain_name = (
                            "/" not in replay_file
                            and "\\" not in replay_file
                            and ".." not in replay_file
                        )
                        if safe_plain_name:
                            (folder / replay_file).write_text(
                                json.dumps(build_sidecar(case["sidecar"])),
                                encoding="utf-8",
                            )

                        result = mcp.read_telemetry_data(
                            str(report_path), replay_tier="L1"
                        )
                        self.assertEqual(result.get("status"), "ok")
                        replay = result.get("replay_file")
                        self.assertIsInstance(replay, dict)
                        self.assertEqual(replay.get("exists"), case["accepted"])
                        self.assertEqual(
                            replay.get("sidecar_source"), case["expected_source"]
                        )
                        if case["accepted"]:
                            self.assertEqual(result.get("warnings"), [])
                            self.assertNotIn("error", replay)
                        else:
                            self.assertTrue(result.get("warnings"))


if __name__ == "__main__":
    unittest.main()
