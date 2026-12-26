"""Contract with the single Rust evaluator, actual CLI/MCP persistence and history."""
import copy
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "assets/ai_coach_template"))
sys.path.insert(0, str(ROOT))
import training_goals as goals
import kovaaks_mcp_server as mcp


class GoalContractTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "state").mkdir()
        (self.root / "state/coach_state.json").write_text("{}", encoding="utf-8")
        self.path = self.root / goals.FILE
        self.example = goals.capabilities()["example"]

    def test_python_creates_exact_fixture_rust_evaluates(self):
        fixture = json.loads((ROOT/"qa/fixtures/coach_goals_contract.json").read_text(encoding="utf-8"))
        for g in fixture["goals"]:
            with patch.object(goals,"_now",return_value=g["created_at_ms"]), patch.object(goals.uuid,"uuid4",return_value=type("UUID",(),{"hex":g["id"]})()):
                result = goals.create(self.root,g["definition"])
            self.assertIsNone(result["goal"]["progress"])
        self.assertEqual(json.loads(self.path.read_text(encoding="utf-8")),fixture)
        self.assertEqual(goals.query(self.root)["total"],7)

    def test_mcp_query_modify_cancel_archive_and_old_prescription(self):
        with patch.dict("os.environ", {"KOVAAKS_COACH_WORKSPACE":str(self.root)}):
            created = mcp.create_training_goal(self.example)
            self.assertEqual(created["status"],"ok")
            g = created["goal"]
            id_ = g["id"]
            self.assertEqual(mcp.training_goal_capabilities()["schema_version"],1)
            self.assertEqual(mcp.query_training_goals(id_)["goals"][0],g)
            self.assertIsNone(g["progress"])
            d=copy.deepcopy(self.example);d["rule"]["required"]=5
            result=mcp.modify_training_goal(id_,1,d)
            self.assertEqual(result["status"],"ok")
            self.assertEqual(result["previous_revision"]["status"],"superseded")
            self.assertEqual(result["goal"]["revision"],2)
            self.assertEqual(mcp.modify_training_goal(id_,1,d)["status"],"error")
            self.assertEqual(mcp.manage_training_goal(id_,2,"cancel")["status"],"ok")
            self.assertEqual(mcp.manage_training_goal(id_,2,"archive")["status"],"ok")
            self.assertEqual(mcp.query_training_goals(id_)["total"],0)
            self.assertEqual(mcp.query_training_goals(id_,True,1,1)["goals"][0]["status"],"superseded")
            self.assertEqual(mcp.query_training_goals(id_,True)["total"],2)
        self.assertEqual((self.root/"state/coach_state.json").read_text(encoding="utf-8"),"{}")

    def test_mcp_workspace_override_routes_catalog_goal_and_prescription_together(self):
        import os
        import ac_brief as brief

        # 本用例只检验工作区归属；Windows 临时目录可能先给出 8.3 别名。
        root = self.root.resolve()
        project = root / "project"
        default = project / "output/ai coach"
        other = root / "custom"
        for workspace, runs in ((default, 1), (other, 2)):
            (workspace / "state").mkdir(parents=True)
            (workspace / "state/coach_state.json").write_bytes(b'{"custom":"keep"}')
            exports = workspace / "exported_sessions"
            exports.mkdir()
            for n in range(runs):
                (exports / f"run-{n}.json").write_text(json.dumps({
                    "schema_version": "1.0.0", "session_meta": {"scenario_name": "Example"},
                }), encoding="utf-8")
        scenario = root / "Example.sce"
        scenario.write_text("Duration=60\n", encoding="utf-8")
        game_playlists = root / "playlists"
        game_playlists.mkdir()
        items = [{"scenario_name": "Example", "target_runs": 3,
                  "target_metric_goal": "10", "action_cue": "steady"}]
        with patch.dict(os.environ, KOVAAKS_PROJECT_ROOT=str(project),
                        KOVAAKS_ROUTE3_SESSIONS_DIR="", KOVAAKS_COACH_WORKSPACE=""), \
                patch.object(brief.sce_parser, "index_sce_files", return_value={"example": str(scenario)}), \
                patch.object(brief, "resolve_kovaaks_playlists_dirs", return_value=[str(game_playlists)]):
            self.assertEqual(mcp.list_local_scenarios()["scenarios"][0]["played_runs"], 1)
            with patch.dict(os.environ, KOVAAKS_COACH_WORKSPACE=str(other)):
                self.assertEqual(mcp.create_training_goal(self.example)["status"], "ok")
                self.assertEqual(mcp.write_training_prescription("Test", "focus", items)["status"], "ok")
                self.assertEqual(mcp.list_local_scenarios()["scenarios"][0]["played_runs"], 2)
            self.assertEqual((default / "state/coach_state.json").read_bytes(), b'{"custom":"keep"}')
            self.assertFalse((default / goals.FILE).exists())
            self.assertTrue((other / goals.FILE).is_file())
            self.assertEqual(json.loads((other / "state/coach_state.json").read_text(encoding="utf-8"))
                             ["active_prescription"]["playlist_name"], "Test")
            self.assertTrue((game_playlists / "Test.json").is_file())
            missing = root / "typo"
            with patch.dict(os.environ, KOVAAKS_COACH_WORKSPACE=str(missing)):
                self.assertEqual(mcp.write_training_prescription("Wrong", "focus", items)["status"], "error")
            self.assertFalse(missing.exists())
            self.assertFalse((game_playlists / "Wrong.json").exists())

    def test_invalid_inputs_and_future_or_corrupt_ledger_no_write(self):
        for key,value in [("rule",{"kind":"python","required":1,"code":"bad"}),
                        ("rule",{"kind":"rolling_count","required":7,"window":5,"any_of":[[{"metric":"score","op":"ge","threshold":0}]]}),
                        ("scenarios",["A"," a "]),("start_at_ms",0),("name",""),("reason",["not text"])]:
            d=copy.deepcopy(self.example);d[key]=value
            with self.subTest(key=key,value=value), self.assertRaises((ValueError,TypeError)):
                goals.create(self.root,d)
            self.assertFalse(self.path.exists())
        for raw in (b"{",b'{"schema_version":3,"goals":[]}',b'{"schema_version":1,"goals":[{}]}',b'{"schema_version":1,"goals":[],"extra":"keep"}'):
            self.path.write_bytes(raw)
            with self.assertRaises(ValueError):goals.create(self.root,self.example)
            self.assertEqual(self.path.read_bytes(),raw)

    def test_cli_no_mcp_and_default_start(self):
        definition=self.root/"goal.json"
        definition.write_text(json.dumps(self.example),encoding="utf-8")
        result=subprocess.run([sys.executable,str(ROOT/"assets/ai_coach_template/training_goals.py"),"--workspace",str(self.root),"create","--file",str(definition)],capture_output=True,text=True,encoding="utf-8")
        self.assertEqual(result.returncode,0,result.stderr)
        g=json.loads(result.stdout)["goal"]
        self.assertEqual(g["definition"]["start_at_ms"],g["created_at_ms"])
        self.assertIsNone(goals.query(self.root)["goals"][0]["progress"])

    def test_concurrent_creates_and_revision_race(self):
        import time
        barrier=threading.Barrier(6); failures=[]
        def create():
            barrier.wait()
            for _ in range(100):
                try: goals.create(self.root,self.example); return
                except OSError: time.sleep(.003)
                except Exception as exc: failures.append(exc); return
            failures.append("retry timeout")
        threads=[threading.Thread(target=create) for _ in range(6)]
        for t in threads:t.start()
        for t in threads:t.join(5)
        self.assertEqual(failures,[])
        self.assertTrue(all(not t.is_alive() for t in threads))
        rows=goals.query(self.root)["goals"]
        self.assertEqual(len({g["id"] for g in rows}),6)
        p=rows[0];goals.modify(self.root,p["id"],p["revision"],self.example)
        with self.assertRaises(ValueError):goals.manage(self.root,p["id"],p["revision"],"cancel")
