"""只测基准协议和回归判定，不启动 GUI、不执行计时任务。"""
from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import tempfile
import unittest

if __package__:
    from . import perf, perf_report as report
else:
    import perf
    import perf_report as report


class PerfTests(unittest.TestCase):
    def test_snapshot_filters_and_preserves_original(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "sessions"
            folder = src / "day"
            folder.mkdir(parents=True)
            raw = b'{"session_meta":{"scenario_name":"PRIVATE", "sampling_rate_hz":480}, "replay_file":"x.replay.json"}'
            (folder / "x.json").write_bytes(raw)
            (folder / "x.replay.json").write_bytes(b'{"replay_version":1}')
            (src / "ignored.json").write_text("{}")
            with perf.fixtures(src) as (env, corpus):
                copy = Path(env["KT_PERF_SESSIONS"])
                self.assertNotEqual(copy, src)
                self.assertEqual((copy/"day"/"x.json").read_bytes(), raw)
                self.assertFalse((copy/"ignored.json").exists())
                self.assertEqual((corpus["reports"], corpus["sidecars"]), (1, 1))
                self.assertNotIn("PRIVATE", json.dumps(corpus))
            self.assertFalse(copy.exists())
            self.assertEqual((folder/"x.json").read_bytes(), raw)

    def test_external_replay_ref_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp)
            for ref in (r"..\one", "D:abs", "../two", "file:stream", ".."):
                perf.write(src / "run.json", dict(session_meta={}, replay_file=ref))
                with self.assertRaises(ValueError), perf.fixtures(src):
                    pass

    def test_filtered_out_rust_case_is_a_failure(self):
        import sys
        with self.assertRaisesRegex(RuntimeError, "exit 0"):
            perf.run_test([sys.executable, "-c", "print('0 passed;')"], None, True)

    def test_mixed_expects_each_phase(self):
        cases = report.required(dict(config=dict(suite="mixed")))
        self.assertEqual(len(cases), 15)
        self.assertIn("mixed_tray_sampling_loaded", cases)
        self.assertIn("mixed_minimized_window", cases)
        self.assertIn("mixed_refresh_sampling_idle", cases)

    def test_invalid_samples_and_quantiles(self):
        for vals in ([], [True], [float("nan")], [-.5], [float("inf")]):
            with self.assertRaises(ValueError):
                report.stats(vals)
        s = report.stats(list(range(1, 101)))
        self.assertEqual((s["p50"], s["p95"], s["p99"]), (50.5, 95, 99))

    def test_isolated_stall_is_visible_and_counter_checked(self):
        row = dict(metrics=dict(interval_us=[2000]*1000 + [4000, 20049.2], wait_timeouts=[1]),
                   meta=dict(over_4ms=1))
        text = report.sampling_tail(row, "sampling_idle", 3)
        for label in ("第 3 轮", "1/1002", "20.049 ms", "等待超时 1 次"):
            self.assertIn(label, text)
        row["meta"]["over_4ms"] = 0
        with self.assertRaises(ValueError):
            report.sampling_tail(row, "sampling_idle", 3)
        self.assertIsNone(report.sampling_tail(dict(metrics=dict(interval_us=[4000]), meta={}), "ok", 1))

    def test_lower_rate_and_higher_cost(self):
        def state(key, old, new):
            series = lambda values: [report.stats([i]) for i in values]
            return report.check_metric(key, series(old), series(new), "p50")["state"]

        self.assertEqual(state("a.effective_hz", [500]*3, [475]*3), "regression")
        self.assertEqual(state("a.effective_hz", [475]*3, [500]*3), "ok")
        self.assertEqual(state("a.refresh_ms", [10]*3, [10, 10, 1000]), "ok")
        self.assertEqual(state("a.refresh_ms", [10]*3, [7, 14, 21]), "recheck")
        self.assertEqual(state("a.refresh_ms", [0]*3, [.1]*3), "ok")
        self.assertEqual(state("a.cpu_total_pct", [0]*3, [80]*3), "regression")

    def tray_fixture(self, root):
        info = dict(completed=True, config=dict(suite="window", rounds=3, window_seconds=10),
                    runs=[dict(round=i, test="native", system_busy_pct=15) for i in range(1, 4)])
        perf.write(root/"manifest.json", info)
        for i in range(1, 4):
            folder = root/("round-%02d" % i)
            folder.mkdir()
            for phase in ("minimized", "tray", "direct_hide"):
                direct = phase == "direct_hide"
                case = "window_" + phase
                meta = dict(frames=0, elapsed_s=10.1, hidden=direct, polling=not direct,
                            status=dict(visible=phase == "minimized", minimized=True))
                metrics = dict(cpu_total_pct=[.12], ui_cpu_total_pct=[0], ui_mcycles_s=[0]*(1 if direct else 10))
                perf.write(folder/(case+".json"), dict(case=case, meta=meta, metrics=metrics))

    def test_tray_check_detects_either_busy_path_even_without_updates(self):
        for case in ("window_tray", "window_direct_hide"):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as tmp, redirect_stdout(io.StringIO()):
                root = Path(tmp)
                self.tray_fixture(root)
                self.assertEqual(report.check_tray(root), 0)
                for path in root.glob("round-*/"+case+".json"):
                    row = report.read(path)
                    data = row["metrics"]
                    data["cpu_total_pct"] = [85]
                    data["ui_cpu_total_pct"] = [84]
                    data["ui_mcycles_s"] = [4100]*len(data["ui_mcycles_s"])
                    perf.write(path, row)
                self.assertEqual(report.check_tray(root), 1)
                self.assertFalse((root/"summary.json").exists())

    def test_tray_check_preserves_uncertainty(self):
        with tempfile.TemporaryDirectory() as tmp, redirect_stdout(io.StringIO()):
            root = Path(tmp)
            self.tray_fixture(root)
            for condition in ("other_thread", "outlier", "cycles_only", "updated", "short", "polling", "missing"):
                for path in root.glob("round-*/window_direct_hide.json"):
                    row = report.read(path)
                    busy = condition == "other_thread" or (condition == "outlier" and path.parent.name == "round-02")
                    row["metrics"]["cpu_total_pct"] = [70] if busy else [0]
                    row["metrics"]["ui_mcycles_s"] = [3000] if condition == "cycles_only" else [0]
                    row["meta"].update(frames=int(condition == "updated"), polling=condition == "polling",
                                       elapsed_s=1 if condition == "short" else 10)
                    if condition == "missing":
                        del row["metrics"]["ui_mcycles_s"]
                    perf.write(path, row)
                self.assertEqual(report.check_tray(root), 2, condition)

    def test_tray_check_refuses_incomplete_or_busy_runs(self):
        with tempfile.TemporaryDirectory() as tmp, redirect_stdout(io.StringIO()):
            root = Path(tmp)
            self.tray_fixture(root)
            p = root/"manifest.json"
            info = report.read(p)
            info["config"]["suite"] = "full"
            perf.write(p, info)
            self.assertEqual(report.check_tray(root), 0)
            for change in (dict(completed=False), dict(runs=[]),
                           dict(config=dict(info["config"], rounds=2)),
                           dict(runs=[dict(r, system_busy_pct=68) for r in info["runs"]])):
                perf.write(p, dict(info, **change))
                self.assertEqual(report.check_tray(root), 2)

    def test_generated_comparison_and_missing_case(self):
        with tempfile.TemporaryDirectory() as tmp, redirect_stdout(io.StringIO()):
            a, b = Path(tmp) / "old", Path(tmp) / "new"
            info = dict(config=dict(suite="sampling", rounds=3), snapshot=None,
                        completed=True, schema=1, runs=[], start_utc="run", commit="fixture",
                        environment=dict(cpu="A"))
            for folder in (a, b):
                folder.mkdir()
                perf.write(folder / "manifest.json", info)
                for n in range(1, 4):
                    subdir = folder / ("round-%02d" % n)
                    subdir.mkdir()
                    for case in report.required(info):
                        perf.write(subdir/(case+".json"),
                                   dict(case=case, metrics=dict(read_us=[40]*40), meta={}))
            self.assertEqual(report.compare(a, b), 0)
            for path in b.glob("round-*/sampling_idle.json"):
                row = report.read(path)
                row["metrics"]["read_us"] = [80]*40
                perf.write(path, row)
            self.assertEqual(report.compare(a, b), 1)
            for path in b.glob("round-*/sampling_idle.json"):
                row = report.read(path)
                row["meta"]["bots"] = 8
                perf.write(path, row)
            self.assertEqual(report.compare(a, b), 2)
            perf.write(b / "manifest.json", dict(info, environment=dict(cpu="B")))
            self.assertEqual(report.compare(a, b), 2)
            (a / "round-02" / "sampling_loaded.json").unlink()
            with self.assertRaises(ValueError):
                report.summarize(a, info)
