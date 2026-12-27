"""跨语言黄金契约：Python 端时间戳解析与回放身份校验回归。"""
import json
import os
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
                self.assertEqual(mcp._report_start_ms(case["input"]), case["report_ms"])

    def test_ac_brief_timestamp_matches_fixture(self):
        for case in load_fixture("timestamps_v1.json")["cases"]:
            with self.subTest(case_id=case["id"]):
                self.assertEqual(
                    ac_brief._route3_ts_to_epoch_ms(case["input"]), case["report_ms"]
                )

    def test_numeric_timestamp_bounds(self):
        for parse in (mcp._report_start_ms, ac_brief._route3_ts_to_epoch_ms):
            for value in (True, False, -1, 2**64, float("inf"), float("nan")):
                with self.subTest(parser=parse.__name__, value=value):
                    self.assertIsNone(parse(value))
            self.assertEqual(parse(2**64 - 1), 2**64 - 1)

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


    def test_local_coach_legacy_replay_identity_matches_fixture(self):
        cases = load_fixture("replay_identity_v1.json")["cases"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sessions = root / "output" / "sessions"
            with patch.object(ac_brief, "_route3_session_dirs", return_value=[str(sessions)]), \
                 patch.dict(os.environ, KOVAAKS_REPLAY_TIER_EXPLICIT="L2"):
                for source in ("same_dir", "fallback"):
                    for index, case in enumerate(cases):
                        with self.subTest(source=source, case_id=case["id"]):
                            folder = root / "exported_sessions" / f"{source}_{index}"
                            replay_dir = folder if source == "same_dir" else sessions / folder.name
                            replay_dir.mkdir(parents=True)
                            name = case["replay_file"]
                            if "/" not in name and "\\" not in name:
                                replay = build_sidecar(case["sidecar"])
                                replay["events"] = [{"event_kind": 0, "t_offset_ms": 8, "target_uid": 1}]
                                (replay_dir / name).write_text(json.dumps(replay), encoding="utf-8")
                            report = {
                                "session_meta": {
                                    "scenario_name": case["scenario_name"],
                                    "timestamp_utc": case["timestamp_utc"],
                                },
                                "replay_file": name,
                            }
                            brief = "\n".join(ac_brief._render_route3_telemetry_section(
                                str(folder / "main.json"), report
                            ))
                            self.assertEqual("Miss#1" in brief, case["accepted"])
                            self.assertEqual("已忽略" in brief, not case["accepted"])

    def test_all_hit_legacy_l2_pacing_matches_mcp_including_boundary_events(self):
        case = load_fixture("replay_identity_v1.json")["cases"][0]
        report = {
            "session_meta": {"scenario_name": case["scenario_name"], "timestamp_utc": case["timestamp_utc"]},
            "replay_file": case["replay_file"],
        }
        replay = build_sidecar(case["sidecar"])
        replay.update(
            duration_ms=4000,
            target_catalog=[{"target_uid": 1, "anchor_pos_cm": [500, 0, 0], "radius_cm": 45}],
            frames=[[8, 0, i % 25, 1, [1], []] for i in range(500)],
            events=[{"event_kind": 1, "t_offset_ms": t, "target_uid": 1} for t in (8, 2000, 4000)],
        )
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, KOVAAKS_REPLAY_TIER_EXPLICIT="L2"):
            folder = Path(tmp)
            (folder / report["replay_file"]).write_text(json.dumps(replay), encoding="utf-8")
            for beam in (False, True):
                with self.subTest(beam=beam):
                    report["is_beam_tracking_session"] = beam
                    lines = ac_brief._render_route3_telemetry_section(str(folder / "main.json"), report)
                    header = next(line.strip() for line in lines if line.strip().startswith("window_s,"))
                    columns = header.split(",")
                    rows = [line.strip() for line in lines if line.strip().startswith(("0-2s,", "2-4s,"))]
                    self.assertEqual(len(rows), 2)
                    expected = mcp._build_replay_ai_digest_py(replay, tier="L2", is_beam=beam)["pacing_2s_windows"]
                    self.assertCountEqual(columns, expected[0].keys())
                    self.assertEqual([row["hits"] for row in expected], [None, None] if beam else [1, 2])
                    self.assertEqual(rows, [
                        ",".join("NA" if row[key] is None else str(row[key]) for key in columns)
                        for row in expected
                    ])
                    self.assertNotIn("Miss#", "\n".join(lines))
                    self.assertNotIn("t_s,pitch_deg", "\n".join(lines))

    def test_malformed_legacy_replay_does_not_abort_the_report(self):
        case = load_fixture("replay_identity_v1.json")["cases"][0]
        report = {
            "session_meta": {"scenario_name": case["scenario_name"], "timestamp_utc": case["timestamp_utc"]},
            "replay_file": case["replay_file"],
        }
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, KOVAAKS_REPLAY_TIER_EXPLICIT="L3"):
            path = Path(tmp) / case["replay_file"]
            for bad in ({"frames": [None, []]}, {"frames": [[None, 0, 0, 0, [], []]] * 2},
                        {"cam_keys": [], "cam_origin_cm": [1]}, {"events": 7},
                        {"duration_ms": 60000}, {"duration_ms": True}):
                with self.subTest(bad=bad):
                    path.write_text(json.dumps({**build_sidecar(case["sidecar"]), **bad}), encoding="utf-8")
                    text = "\n".join(ac_brief._render_route3_telemetry_section(str(path.parent / "run.json"), report))
                    self.assertIn("已忽略", text)
                    self.assertIn("对账校验", text)
                    self.assertNotIn("t_s,pitch_deg", text)

    def test_explicit_l2_omits_embedded_l3_trajectory(self):
        for title in ("三档专属 · 全程 10Hz", "Tier 3 Exclusive · Full-Run 10Hz"):
            report = {
                "export_replay_tier": "L3", "replay_file": "test.replay.json",
                "replay_ai_digest": f"Miss#1\n- {title}:\n```csv\nt_s,pitch_deg,yaw_deg,aim_spd_deg_s,guide_uid\n0.0,0,0,0,1\n```",
            }
            with self.subTest(title=title), patch.dict(os.environ, KOVAAKS_REPLAY_TIER_EXPLICIT="L2"), \
                 patch.object(ac_brief, "_resolve_route3_replay_sidecar_path") as resolve:
                text = "\n".join(ac_brief._render_route3_telemetry_section("run.json", report))
                resolve.assert_not_called()
                self.assertIn("Miss#1", text)
                self.assertNotIn("10Hz", text)
                self.assertNotIn("0.0,0,0,0,1", text)

    def test_local_coach_uses_embedded_digest_without_loading_sidecar(self):
        report = {
            "session_meta": {"scenario_name": "Pasu", "timestamp_utc": "2023-11-14T22:13:20Z"},
            "replay_file": "unused.replay.json",
            "export_replay_tier": "L3",
            "replay_ai_digest": "already verified replay",
        }
        with patch.object(ac_brief, "_resolve_route3_replay_sidecar_path") as resolve, \
             patch.dict(os.environ, KOVAAKS_REPLAY_TIER_EXPLICIT="L3"):
            lines = ac_brief._render_route3_telemetry_section("main.json", report)
        resolve.assert_not_called()
        self.assertIn("  already verified replay", lines)


if __name__ == "__main__":
    unittest.main()
