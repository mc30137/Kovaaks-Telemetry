"""AI 教练证据归属与口径回归；只在临时工作区创建合成数据。"""
import io
import gzip
import shutil
import subprocess
import json
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from datetime import datetime
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "assets" / "ai_coach_template"), str(ROOT)]
import ac_brief as coach
import kovaaks_mcp_server as mcp

START = 1_700_000_000_000


def report(name="Pasu", ts=START, shots=500, beam=False):
    return {
        "schema_version": "1.0.0",
        "session_meta": {
            "scenario_name": name, "timestamp_utc": ts,
            "integrity_check": {"telemetry_shots_fired": shots},
            "sampling_rate_hz": 480, "raw_input_rate_hz": 2150,
            "sensitivity": {"cm_per_360": 35.5},
        },
        "is_beam_tracking_session": beam,
        "tracking_analysis": {"applicable": True, "velocity_gain_mean": 0.0,
                              "reversal_reaction_latency_ms_avg": 0.0},
        "accuracy_heatmap": {"coordinate_system": "view_aligned_target_plane_normalized_uv"},
        "flick_kinetics": {
            "total_flicks_analyzed": 0 if beam else shots,
            "initial_landing_classification_pct": {"on_target_initial": 0 if beam else 80},
        },
        "reaction_time_funnel_ms": {"micro_correction_avg": 0 if beam else 45},
    }


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        # Match project_root(): Windows temp paths may use an alias.
        self.root = Path(temp.name).resolve()
        self.exports = self.root / "exported_sessions"
        self.exports.mkdir()
        env = patch.multiple(coach, BASE_DIR=str(self.root), ROOT=str(self.root),
                             STATE_FILE=str(self.root / ".state.json"),
                             COACH_STATE_FILE=str(self.root / "state/coach_state.json"))
        env.start()
        self.addCleanup(env.stop)
        dirs = patch.object(coach, "_route3_session_dirs", return_value=[str(self.exports)])
        dirs.start()
        self.addCleanup(dirs.stop)

    def write(self, data, name="test.json"):
        (self.exports / name).write_text(json.dumps(data), encoding="utf-8")

    def test_native_scan_accepts_valid_and_skips_bad_archives(self):
        native = self.root / "native"
        native.mkdir()
        healthy = native / "good.krun.gz"
        data = {"scenario": "Synthetic", "window_start_epoch_ms": START,
                "duration_ms": 1000, "trace": [[i * 10, 0, 0, 0] for i in range(12)]}
        healthy.write_bytes(gzip.compress(json.dumps(data).encode()))
        (native / "bad.krun.gz").write_bytes(b"not gzip")
        (native / "truncated.krun.gz").write_bytes(healthy.read_bytes()[:18])
        (native / "bad-json.krun.gz").write_bytes(gzip.compress(b"{"))
        (native / "bad-shape.krun.gz").write_bytes(gzip.compress(b"[]"))
        cache = coach.sources.CacheIndex(str(self.root / "cache.json"))
        with patch.object(coach.sources, "NATIVE_RUNS_DIR", str(native)):
            for _ in range(2):  # cold scan and cache hit use identical validation
                rows = coach.sources._scan_native_runs(cache)
                self.assertEqual([(r["scenario"], r["has_trace"]) for r in rows], [("Synthetic", True)])

    def test_truncated_perf_does_not_discard_metadata(self):
        bad = self.root / "truncated.perf"
        bad.write_bytes(b"\x0d\x00")  # fixed-width protobuf value cut short
        entry = {"source": "kovaak_csv", "scenario": "Synthetic", "window_start_epoch_ms": START,
                 "duration_ms": 1000, "perf_path": str(bad), "facts": {"score": 10}}
        with patch.object(coach.sce_parser, "get_scenario_physics", return_value=None):
            bundle = coach.sources.load_full_run(entry)
        self.assertIsNone(bundle["perf"])
        self.assertEqual(bundle["stats"]["facts"]["score"], 10)

    def test_packaged_coach_imports_with_all_managed_modules(self):
        # 从实际发布资产构造独立工作区；Rust 安装测试另行逐项、逐字节核对注册集合。
        template = ROOT / "assets/ai_coach_template"
        managed = [f.name for f in template.iterdir() if f.is_file()]
        runtime = self.root / "output" / "ai coach"
        runtime.mkdir(parents=True)
        for name in managed:
            shutil.copyfile(template / name, runtime / name)
            self.assertEqual((runtime / name).read_bytes(), (template / name).read_bytes())
        result = subprocess.run([sys.executable, str(runtime / "ac_brief.py"), "--help"],
                                cwd=str(runtime), capture_output=True, check=True)
        self.assertIn(b"--sens-audit", result.stdout)
        self.assertIn(b"--exported", result.stdout)

    def test_packaged_goal_capabilities_do_not_load_replay_or_discover_game_paths(self):
        # 服务旁安装布局；不借用源码树或旧解释器的 sys.modules。
        runtime = self.root / "service"
        runtime.mkdir()
        for path in (ROOT / "assets/ai_coach_template").glob("*.py"):
            shutil.copyfile(path, runtime / path.name)
        for name in ("kovaaks_mcp_server.py", "kovaaks_mcp_replay.py"):
            shutil.copyfile(ROOT / name, runtime / name)
        for entry in ("import training_goals as api; caps = api.capabilities()",
                      "import kovaaks_mcp_server as api; caps = api.training_goal_capabilities()"):
            probe = (
                "import json,sys; from pathlib import Path; sys.path.insert(0,sys.argv[1]); "
                + entry + "; print(json.dumps({'schema': caps['schema_version'], 'modules': sorted("
                "name for name in sys.modules if (Path(sys.argv[1]) / (name+'.py')).is_file() "
                "and not name.startswith('kovaaks_mcp_'))}))"
            )
            result = subprocess.run([sys.executable, "-I", "-c", probe, str(runtime)],
                                    capture_output=True, check=True, cwd=self.root)
            self.assertEqual(json.loads(result.stdout),
                             {"schema": 1, "modules": ["coach_document_io", "training_goals"]})

    def test_flat_session_key_uses_gui_local_day_and_handles_invalid_time(self):
        day = datetime.fromtimestamp(START / 1000).strftime("%Y-%m-%d")
        self.assertEqual(coach._route3_session_key("run.json", report()), f"{day}/run.json")
        self.assertEqual(coach._route3_session_key("run.json", report(ts=10**100)), "run.json")

    def test_mark_analyzed_does_not_mark_another_day_with_the_same_filename(self):
        days = ["2026-11-27", "2026-11-28"]
        self.write({"sessions": [
            {"session_key": f"{day}/run.json", "exported_rel_path": f"exported_sessions/{day}/run.json"}
            for day in days
        ]}, "manifest.json")
        coach.mark_coach_state_analyzed([r"2026-11-28\run.json"], "today", sync_runs=False)
        rows = coach.load_json(str(self.exports / "manifest.json"))["sessions"]
        self.assertFalse(rows[0].get("analyzed"))
        self.assertTrue(rows[1]["analyzed"])
        self.assertEqual(rows[1]["summary"], "today")

    def test_mcp_reads_aliases_only_under_the_resolved_project(self):
        self.write(report())
        other = self.root / "other"
        other.mkdir()
        alias = other / "reports"
        if os.name == "nt":
            # A junction works without the Windows symlink privilege. Arguments are fixture names.
            import subprocess
            subprocess.run(["cmd.exe", "/d", "/c", "mklink", "/J", "reports",
                            r"..\exported_sessions"], cwd=other, check=True,
                           stdout=subprocess.DEVNULL)
        else:
            alias.symlink_to(self.exports, target_is_directory=True)

        for root in (self.exports, alias):
            with patch.dict(os.environ, KOVAAKS_PROJECT_ROOT=str(root)):
                for path in ("test.json", str(alias / "test.json"), str(self.exports / "test.json")):
                    with self.subTest(root=root, path=path):
                        result = mcp.read_telemetry_data(path)
                        self.assertEqual(result["status"], "ok", result.get("error"))
                        self.assertEqual(result["relative_path"], "test.json")
        with patch.dict(os.environ, KOVAAKS_PROJECT_ROOT=str(other)):
            result = mcp.read_telemetry_data("reports/test.json")
            self.assertEqual(result["status"], "error")
            self.assertIn("路径越界", result["error"])

    @unittest.skipUnless(os.name == "nt", "requires Windows short filenames")
    def test_mcp_reads_windows_short_path_when_available(self):
        import ctypes
        name = "Long telemetry filename.json"
        self.write(report(), name)
        report_path = self.exports / name
        buf = ctypes.create_unicode_buffer(32768)
        size = ctypes.windll.kernel32.GetShortPathNameW(str(report_path), buf, len(buf))
        self.assertTrue(0 < size < len(buf), "GetShortPathNameW failed for the test report")
        short = Path(buf.value)
        if short == report_path:
            self.skipTest("test volume supplied no distinct 8.3 path")
        with patch.dict(os.environ, KOVAAKS_PROJECT_ROOT=str(short.parent)):
            result = mcp.read_telemetry_data(str(short))
            self.assertEqual(result["status"], "ok", result.get("error"))
            self.assertEqual(result["relative_path"], name)

    def test_only_unique_same_run_contributes_evidence_and_writeback_key(self):
        match = coach._load_route3_telemetry_section_with_key
        for scenario, ts in [("Pasu Small", START - 65000), ("Pasu Small", START),
                             ("Pasu", START - 86400000), ("Pasu", None), ("", START)]:
            with self.subTest(scenario=scenario, ts=ts):
                self.write(report(scenario, ts))
                self.assertEqual(match("Pasu", START), (None, [], None))
        self.write(report(" PASU ", START + 3000))
        self.assertTrue(match("Pasu", START)[2].endswith("/test.json"))
        nearby = [dict(scenario="Pasu", window_start_epoch_ms=START + t) for t in [0, 6000]]
        self.assertEqual(match("Pasu", START, nearby), (None, [], None))
        self.write(report("Pasu", START - 2000), "ambiguous.json")
        self.assertEqual(match("Pasu", START), (None, [], None))

    def test_csv_only_cli_does_not_borrow_spatial_evidence_or_mark_another_run(self):
        self.write(report("Pasu Small", START - 65000))
        run = dict(run_key="run1", scenario="Pasu", source="csv", duration_ms=60000,
                   window_start_epoch_ms=START, completed_at_local="", seq_id=1, date_str="")
        out = io.StringIO()
        with patch.object(coach.sources, "CacheIndex"), \
             patch.object(coach.sources, "index_ac_analyses", return_value={}), \
             patch.object(coach.sources, "discover_unified_runs", return_value=[run]), \
             patch.object(coach.sce_parser, "get_scenario_physics", return_value=None), \
             patch.object(sys, "argv", ["ac_brief.py", "--run", "1"]), redirect_stdout(out):
            self.assertEqual(coach.main(), 0)
        self.assertNotIn("## 4b. 3D", out.getvalue())
        self.assertNotIn("click_on_move_ratio low", out.getvalue())
        self.assertNotIn("逐次移动 0 次", out.getvalue())
        self.assertFalse(coach.read_coach_state()["analyzed"])
        self.assertIn("run1", coach.read_state()["history_keys"])

    def test_matching_excludes_incomplete_and_conflicting_reports(self):
        d = report()
        for conflict in [{"incomplete_frame_data": True}, {"official_shots_fired": 333}]:
            d["session_meta"]["integrity_check"] = dict(telemetry_shots_fired=500, **conflict)
            self.write(d)
            self.assertEqual(coach._load_route3_telemetry_section_with_key("Pasu", START), (None, [], None))

    def test_guessed_csv_start_does_not_link_a_nearby_run(self):
        self.write(report())
        run = dict(run_key="run1", scenario="Pasu", source="kovaak_csv", duration_ms=30000,
                   window_start_epoch_ms=START, completed_at_local="", seq_id=1, date_str="")
        with patch.object(coach.sce_parser, "get_scenario_physics", return_value=None):
            brief = coach.build_unified_brief(run, [run], None, {})
        self.assertNotIn("## 4b. 3D", brief)
        self.assertNotIn("_matched_route3_key", run)

    def test_missing_is_not_zero_and_mouse_turn_is_not_target_turn(self):
        for metrics in [{}, {"click_on_move_ratio": None}]:
            self.assertFalse(coach.km.generate_observations("dynamic_clicking", metrics, {}, {}))
        obs = coach.km.generate_observations("dynamic_clicking", {"click_on_move_ratio": 0}, {}, {})
        self.assertTrue(obs)
        obs = coach.km.generate_observations("continuous_tracking", {"post_reversal_speed_ratio": 2}, {}, {})
        self.assertIn("鼠标", obs[0]["meaning"])
        self.assertNotIn("目标折返", obs[0]["meaning"])

    def test_exported_clicks_with_tracking_keep_clicks_and_real_sampling_rates(self):
        for n in (249, 250, 500):
            self.write(report(shots=n))
            out = io.StringIO()
            with redirect_stdout(out):
                self.assertEqual(coach.cmd_exported_brief(no_mark=True), 0)
            text = out.getvalue()
            self.assertIn("一步到位 80", text)
            self.assertIn("跟靶同步动力学", text)
            self.assertIn("480Hz", text)
            self.assertIn("2150Hz", text)
            self.assertNotIn("变向反应延迟=0", text)
            self.assertNotIn("增益(Gain)=0", text)

    def test_beam_and_legacy_tick_controls(self):
        d = report(beam=True)
        self.assertTrue(coach._route3_is_continuous_tracking(d))
        d["tracking_analysis"]["applicable"] = False
        self.assertTrue(coach._route3_is_beam_like(d))
        self.assertFalse(coach._route3_is_continuous_tracking(d))
        del d["is_beam_tracking_session"]
        d["shot_events"] = [{"ttfm_ms": 5, "primary_flick_ms": 5, "micro_corr_ms": 3,
                              "trigger_delay_ms": 4}] * 300
        d["reaction_time_funnel_ms"]["total_ttfs_avg"] = 17
        self.assertTrue(coach._route3_is_beam_like(d))
        d["reaction_time_funnel_ms"]["total_ttfs_avg"] = 180
        d["shot_events"][0]["ttfm_ms"] = 160
        self.assertFalse(coach._route3_is_beam_like(d))

    def test_comparison_requires_more_than_one_valid_direction(self):
        d = report(beam=True)
        sectors = {"e": {"sample_frames": 20, "time_on_target_pct": 88}}
        d["tracking_analysis"]["directional_8way"] = sectors
        self.write(d)
        out = io.StringIO()
        with redirect_stdout(out):
            coach.cmd_exported_brief(no_mark=True)
        self.assertNotIn("最弱", out.getvalue())
        self.assertIsNone(mcp._directional_8way_summary(sectors))
        sectors["w"] = {"sample_frames": 21, "time_on_target_pct": 74}
        self.assertEqual(mcp._directional_8way_summary(sectors)["weakest"]["sector"], "w")

    def test_bucket_excludes_beam_zeros_and_weights_runs_equally(self):
        sessions = [(0, report())]  # 热身
        for n, ratio in [(20, .8), (20, .8), (60, 1.2)]:
            d = report(shots=n)
            d["shot_events"] = [{"landing_ratio": ratio, "flick_angle_deg": 5}] * n
            sessions.append((len(sessions), d))
        sessions.extend((i, report("SmoothBot", beam=True)) for i in range(4, 8))
        text = coach._build_sensitivity_bucket_comparison_markdown(sessions)
        self.assertIn("| 80.0% |", text)
        self.assertIn("| 45.0 |", text)
        self.assertIn("| — / 0.80 / — |", text)

    def test_empty_profile_has_no_measured_polling_rate(self):
        with redirect_stdout(io.StringIO()):
            coach.cmd_sync_memory([], None)
        profile = (self.root / "memory/player_profile.md").read_text(encoding="utf-8")
        self.assertNotIn("125Hz", profile)

    def test_angle_bands_match_compact_and_raw_reports(self):
        pairs = [(-2, .7), (3, .8), (-18, 1.2), (19, 1.3), (2, .1), (9, 4)]
        raw = {"shot_events": [dict(flick_angle_deg=a, landing_ratio=g) for a, g in pairs]}
        compact = {"shot_events_compact_csv": "```csv\n" + "\n".join(
            f"1,0,1,0,0,0,{a},SE,1,1,1,1,ON,{g},1,0" for a, g in pairs) + "\n```"}
        for data in (raw, compact):
            self.assertEqual(coach._landing_gain_medians(data), [.7, 1.0, 1.3])

    def test_tracking_preserves_measured_zero_and_legacy_nonzero(self):
        tr = {"applicable": True, "velocity_gain_mean": 0.0}
        self.assertIsNone(coach._tracking_gain(tr))
        tr["velocity_gain_p25_p75"] = [0, 0]
        self.assertEqual(coach._tracking_gain(tr), 0.0)
        tr = {"applicable": True, "velocity_gain_mean": 1.1, "reversal_reaction_latency_ms_avg": 122}
        self.assertEqual(coach._tracking_gain(tr), 1.1)
        self.assertEqual(coach._reversal_latency(tr), 122)

    def test_mcp_replay_requires_matching_scenario_and_start(self):
        data = report(ts="2023-11-14T22:13:20.000Z", beam=True)
        data["replay_file"] = "test.replay.json"
        folder = self.exports / "2023-11-14"
        folder.mkdir()
        path = folder / "test.json"
        path.write_text(json.dumps(data), encoding="utf-8")
        fallback = self.root / "output" / "sessions" / folder.name
        fallback.mkdir(parents=True)
        replay = {
            "replay_version": "1.0.0", "scenario_name": "Pasu",
            "session_start_utc_ms": START, "duration_ms": 8,
            "frames": [[0, 0, 0, 0, [], []], [8, 0, 0, 0, [], []]],
            "events": [{"event_kind": 2, "t_offset_ms": 8, "target_uid": 1}],
        }
        with patch.object(mcp, "project_root", return_value=self.root):
            for target in (folder, fallback):
                companion = target / data["replay_file"]
                for change in ({}, {"scenario_name": "Pasu Small"},
                               {"session_start_utc_ms": START + 60_000},
                               {"replay_version": "0.5.1"}, {"frames": []},
                               {"duration_ms": True}, {"duration_ms": "8"},
                               {"duration_ms": 60000}, {"frames": [None, None]}):
                    with self.subTest(source=target.parent.name, change=change):
                        companion.write_text(json.dumps({**replay, **change}), encoding="utf-8")
                        result = mcp.read_telemetry_data(str(path), replay_tier="L2")
                        self.assertEqual(result["status"], "ok")
                        self.assertEqual(result["replay_file"]["exists"], not change)
                        if change:
                            self.assertNotIn("ai_digest", result["replay_file"])
                            self.assertTrue(result["warnings"])
                        else:
                            pacing = result["replay_file"]["ai_digest"]["pacing_2s_windows"]
                            self.assertEqual(pacing[0]["kills"], 1)
                companion.unlink()

    def test_mcp_rejects_unreadable_sidecar_and_preserves_main_report(self):
        data = report(ts="2023-11-14T22:13:20Z")
        data["replay_file"] = "run.replay.json"
        self.write(data)
        with patch.object(mcp, "project_root", return_value=self.root):
            for raw in ("[1,2]", "{"):
                with self.subTest(raw=raw):
                    (self.exports / "run.replay.json").write_text(raw, encoding="utf-8")
                    result = mcp.read_telemetry_data("exported_sessions/test.json")
                    self.assertEqual(result["status"], "ok")
                    self.assertFalse(result["replay_file"]["exists"])
                    self.assertEqual(result["replay_file"]["sidecar_source"], "rejected")
                    self.assertTrue(result["warnings"])

    def test_mcp_obeys_embedded_replay_tier_and_status(self):
        data = report()
        key = "exported_sessions/test.json"
        data.update(export_replay_tier="L3", replay_digest_status="embedded",
                    replay_ai_digest="Miss#1\n- Tier 3 Exclusive · Full-Run 10Hz:\n0.0,0,0,0,1")
        with patch.object(mcp, "project_root", return_value=self.root):
            self.write(data)
            full = mcp.read_telemetry_data(key)
            self.assertIn("10Hz", full["replay_file"]["embedded_ai_digest"])
            self.assertFalse(any("replay_file" in w for w in full["warnings"]))
            reduced = mcp.read_telemetry_data(key, replay_tier="L2")
            self.assertEqual(reduced["replay_file"]["embedded_ai_digest"], "Miss#1")
            data["replay_digest_status"] = "unavailable_sidecar_missing_or_corrupt"
            self.write(data)
            rejected = mcp.read_telemetry_data(key)
            self.assertNotIn("embedded_ai_digest", rejected["replay_file"] or {})
            self.assertTrue(rejected["warnings"])

    def test_compact_review_keeps_evidence_and_does_not_read_replay(self):
        data=report()
        data.update(export_replay_tier="L2",replay_digest_status="embedded",replay_ai_digest="Miss#1")
        self.write(data)
        with patch.object(mcp,"project_root",return_value=self.root), patch.object(mcp,"_replay_summary",wraps=mcp._replay_summary) as replay:
            concise=mcp.read_telemetry_data("exported_sessions/test.json",summary_only=True)
            replay.assert_not_called()
            self.assertEqual(concise["status"],"ok")
            self.assertEqual(concise["effective_replay_tier"],"L2")
            self.assertTrue(concise["summary_only"])
            full=mcp.read_telemetry_data("exported_sessions/test.json",summary_only=True,replay_tier="L2")
            replay.assert_called_once()
            self.assertIn("Miss#1",full["replay_file"]["embedded_ai_digest"])
        with patch.object(coach,"_render_route3_replay_section",side_effect=AssertionError("compact must not load replay")):
            text="\n".join(coach._render_route3_telemetry_section("run.json",data,compact=True))
            self.assertIn("未读取侧车",text)
            self.assertIn("甩枪",text)
            self.assertIn("对账校验",text)

    def test_paused_or_unverified_windows_never_become_complete_coach_evidence(self):
        for extra in ({"pause_detected":True},{"official_pauses":[1,0.2]},{"official_pauses":{"count":0}},{"duration_unverified":True},{"duration_unverified":"bad"},{"incomplete_frame_data":True}):
            with self.subTest(extra=extra):
                data=report()
                data["session_meta"]["integrity_check"].update(extra)
                self.write(data)
                self.assertFalse(coach._route3_is_valid_3d(data))
                with patch.object(mcp,"project_root",return_value=self.root):
                    compact=mcp.read_telemetry_data("exported_sessions/test.json",summary_only=True)
                    self.assertNotIn("flick_kinetics",compact)
                    self.assertTrue(any("完整动作证据" in w for w in compact["warnings"]))
                    full=mcp.read_telemetry_data("exported_sessions/test.json")
                    self.assertIn("flick_kinetics",full)
                with redirect_stdout(io.StringIO()) as out:
                    coach.cmd_exported_brief(no_mark=True,compact=True)
                self.assertNotIn("遥测复盘简报",out.getvalue())

    def test_manifest_fast_skip_already_reviewed_without_opening(self):
        data=report()
        path=self.exports/"old.json"
        path.write_text(json.dumps(data),encoding="utf-8")
        manifest=self.exports/"manifest.json"
        manifest.write_text(json.dumps({"schema_version":1,"sessions":[{"session_key":"old.json","exported_rel_path":"exported_sessions/old.json"}]}),encoding="utf-8")
        coach.mark_coach_state_analyzed(["old.json"],sync_runs=False)
        with patch.object(coach,"load_json",side_effect=AssertionError("reviewed report should not be read")), redirect_stdout(io.StringIO()):
            self.assertEqual(coach.cmd_exported_brief(no_mark=True,compact=True),0)

    def test_l3_request_without_sidecar_keeps_l2_evidence_and_explains_limit(self):
        data = report()
        data.update(export_replay_tier="L2", replay_digest_status="embedded", replay_ai_digest="Miss#1")
        self.write(data)
        with patch.object(mcp, "project_root", return_value=self.root), \
             patch.dict(os.environ, KOVAAKS_REPLAY_TIER_EXPLICIT="L3"):
            result = mcp.read_telemetry_data("exported_sessions/test.json", replay_tier="L3")
            self.assertEqual(result["effective_replay_tier"], "L2")
            self.assertEqual(result["replay_file"]["embedded_ai_digest"], "Miss#1")
            self.assertTrue(any("仅含 L2" in w for w in result["warnings"]))
            text = "\n".join(coach._render_route3_telemetry_section("run.json", data))
            self.assertIn("仅含 L2", text)
            self.assertIn("Miss#1", text)
            data["replay_digest_status"] = "unavailable_sidecar_missing_or_corrupt"
            text = "\n".join(coach._render_route3_telemetry_section("run.json", data))
            self.assertNotIn("Miss#1", text)
            self.assertIn("已忽略", text)

    def test_mcp_and_web_brief_distinguish_missing_and_zero_tracking(self):
        data = report(beam=True)
        tracking = data["tracking_analysis"]
        tracking["directional_8way"] = {
            "E": {"sample_frames": 100, "time_on_target_pct": 70,
                  "velocity_gain_mean": 0.0, "lag_pct": 100.0},
            "W": {"sample_frames": 100, "time_on_target_pct": 90,
                  "velocity_gain_mean": 0.0, "lag_pct": 0.0},
        }
        with patch.object(mcp, "project_root", return_value=self.root):
            for quartiles, gain, reversal in ((None, None, 0), ([0, 0], 0, 0), (None, 1.1, 122)):
                with self.subTest(gain=gain, reversal=reversal):
                    tracking.update(velocity_gain_p25_p75=quartiles, velocity_gain_mean=gain or 0,
                                    reversal_reaction_latency_ms_avg=reversal)
                    self.write(data)
                    result = mcp.read_telemetry_data("exported_sessions/test.json")
                    metrics = result["tracking_analysis"]
                    self.assertEqual(metrics["velocity_gain_mean"], gain)
                    self.assertEqual(metrics["reversal_reaction_latency_ms_avg"], reversal or None)
                    sectors = metrics["directional_8way"]
                    self.assertEqual(sectors["weakest"]["velocity_gain_mean"], 0)
                    self.assertIsNone(sectors["strongest"]["velocity_gain_mean"])
        out = io.StringIO()
        with redirect_stdout(out):
            self.assertEqual(coach.cmd_exported_brief(no_mark=True), 0)
        line = next(line for line in out.getvalue().splitlines() if "跟枪八方向扇区" in line)
        self.assertIn("Gain 0.00x", line)
        self.assertIn("Gain —", line)

    def test_mcp_replay_suffix_and_timestamp_edge_cases(self):
        folder = self.exports / "2023-11-14"
        folder.mkdir()
        (folder / "notes.txt").write_text("not json", encoding="utf-8")
        replay_base = {
            "replay_version": "1.0.0", "scenario_name": "Pasu",
            "duration_ms": 8,
            "frames": [[0, 0, 0, 0, [], []], [8, 0, 0, 0, [], []]],
            "events": [{"event_kind": 2, "t_offset_ms": 8, "target_uid": 1}],
        }
        with patch.object(mcp, "project_root", return_value=self.root):
            txt_report = report(ts="2023-11-14T22:13:20.000Z", beam=True)
            txt_report["replay_file"] = "notes.txt"
            txt_path = folder / "txt.json"
            txt_path.write_text(json.dumps(txt_report), encoding="utf-8")
            res_txt = mcp.read_telemetry_data(str(txt_path), replay_tier="L2")
            self.assertEqual(res_txt["status"], "ok")
            self.assertFalse(res_txt["replay_file"]["exists"])
            self.assertEqual(res_txt["replay_file"]["sidecar_source"], "rejected")
            self.assertNotIn("parse_error", res_txt["replay_file"])
            self.assertTrue(res_txt["warnings"])

            for bad_ts in ("2023-99-99T00:00:00Z", "not-a-date TimeStamp", "2023-11-14T22:13.5Z"):
                with self.subTest(bad_ts=bad_ts):
                    self.assertIsNone(mcp._report_start_ms(bad_ts))
                    (folder / "bad.replay.json").write_text(
                        json.dumps({**replay_base, "session_start_utc_ms": START}),
                        encoding="utf-8",
                    )
                    bad_rep = report(ts=bad_ts, beam=True)
                    bad_rep["replay_file"] = "bad.replay.json"
                    bad_path = folder / "bad.json"
                    bad_path.write_text(json.dumps(bad_rep), encoding="utf-8")
                    res_bad = mcp.read_telemetry_data(str(bad_path), replay_tier="L2")
                    self.assertEqual(res_bad["status"], "ok")
                    self.assertFalse(res_bad["replay_file"]["exists"])
                    self.assertEqual(res_bad["replay_file"]["sidecar_source"], "rejected")
                    self.assertNotIn("parse_error", res_bad["replay_file"])
                    self.assertTrue(res_bad["warnings"])

            for ts, expected_ms in (
                ("2023-11-14T22:13:20.5Z", 1700000000500),
                ("2023-11-14T22:13:20.123456789Z", 1700000000123),
                ("2023-11-14T22:13:20.5+08:00", 1699971200500),
            ):
                with self.subTest(ts=ts):
                    self.assertEqual(mcp._report_start_ms(ts), expected_ms)
                    (folder / "good.replay.json").write_text(
                        json.dumps({**replay_base, "session_start_utc_ms": expected_ms}),
                        encoding="utf-8",
                    )
                    good_rep = report(ts=ts, beam=True)
                    good_rep["replay_file"] = "good.replay.json"
                    good_path = folder / "good.json"
                    good_path.write_text(json.dumps(good_rep), encoding="utf-8")
                    res_good = mcp.read_telemetry_data(str(good_path), replay_tier="L2")
                    self.assertEqual(res_good["status"], "ok")
                    self.assertTrue(res_good["replay_file"]["exists"])
                    self.assertNotIn("parse_error", res_good["replay_file"])
                    self.assertIn("ai_digest", res_good["replay_file"])
                    self.assertEqual(res_good["warnings"], [])
