"""真实磁盘升级事务测试；只使用临时合成工作区，不读个人档案。"""
import json
from pathlib import Path
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "assets/ai_coach_template"))
import ac_brief as coach


class UpgradeTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.ledger = self.root / "state/coach_state.json"
        self.ledger.parent.mkdir()
        self.state = self.root / ".state.json"
        self.state.write_text("{}", encoding="utf-8")
        self.manifest = self.root / "exported_sessions/manifest.json"
        self.manifest.parent.mkdir()
        for key, value in (("BASE_DIR", self.root), ("COACH_STATE_FILE", self.ledger), ("STATE_FILE", self.state)):
            p = patch.object(coach, key, str(value))
            p.start()
            self.addCleanup(p.stop)

    def test_unknown_or_damaged_state_keeps_all_original_bytes(self):
        self.ledger.write_bytes(b'{"analyzed":{"old":{"summary":"kept"}}}')
        for bad in (b"{", b'{"schema_version":2}', b'{"history":[],"history_keys":{}}'):
            self.state.write_bytes(bad)
            before = self.ledger.read_bytes()
            with self.assertRaises(ValueError):
                coach.mark_coach_state_analyzed(["new.json"])
            self.assertEqual(self.state.read_bytes(), bad)
            self.assertEqual(self.ledger.read_bytes(), before)
        self.state.write_text("{}", encoding="utf-8")
        self.manifest.write_bytes(b'{"schema_version":10,"sessions":[]}')
        before = self.ledger.read_bytes()
        with self.assertRaises(ValueError):
            coach.mark_coach_state_analyzed(["new.json"], sync_runs=False)
        self.assertEqual(self.ledger.read_bytes(), before)
        self.assertEqual(self.manifest.read_bytes(), b'{"schema_version":10,"sessions":[]}')

    def test_legacy_and_independent_personal_files_survive(self):
        raw = b'{"analyzed_files":["old.json"],"analyzed":{"another":true},"custom":{"keep":[1,2]},"active_prescription":{"manual":"old"}}'
        self.ledger.write_bytes(raw)
        personal = {"memory/preferences.md": b"custom\r\n", "research/scripts/a.py": b"\xff\n",
                    "research/findings/f.json": b"not a managed file", "memory/coaching_log.md": b"history"}
        for rel, data in personal.items():
            path = self.root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        coach.mark_coach_state_analyzed(["new.json"], sync_runs=False)
        coach.mark_coach_state_analyzed(["new.json"], sync_runs=False)
        saved = json.loads(self.ledger.read_text())
        self.assertEqual(set(saved["analyzed"]), {"old.json", "another", "new.json"})
        self.assertEqual(saved["custom"], {"keep":[1,2]})
        self.assertEqual(saved["active_prescription"], {"manual":"old"})
        self.assertIn(raw, [p.read_bytes() for p in (self.ledger.parent/"legacy_backups").glob("*.bak")])
        for rel, data in personal.items():
            self.assertEqual((self.root/rel).read_bytes(), data)

    def test_concurrent_writers_retry_without_losing_marks(self):
        errors = []
        barrier = threading.Barrier(8)
        def worker(i):
            import time
            barrier.wait()
            for _ in range(100):
                try:
                    coach.mark_coach_state_analyzed([f"run-{i}.json"], sync_runs=False)
                    return
                except OSError:
                    time.sleep(.003)
                except Exception as exc:
                    errors.append(exc)
                    return
            errors.append("retry exhausted")
        threads = [threading.Thread(target=worker, args=(i,)) for i in range(8)]
        for t in threads: t.start()
        for t in threads: t.join(5)
        self.assertEqual(errors, [])
        self.assertTrue(all(not t.is_alive() for t in threads))
        self.assertEqual(set(json.loads(self.ledger.read_text())["analyzed"]),
                         {f"run-{i}.json" for i in range(8)})

    def test_profile_exact_block_and_malformed_refused(self):
        old = "手写\r\n<start>旧<end>尾  \r\n"
        self.assertEqual(coach._replace_memory_block(old, "<start>", "<end>", "<start>新<end>"),
                         "手写\r\n<start>新<end>尾  \r\n")
        for broken in ("<start>", "<end><start>", "<start><start><end>"):
            with self.assertRaises(ValueError):
                coach._replace_memory_block(broken, "<start>", "<end>", "new")

    def test_default_prompts_and_opt_in_protocol(self):
        base = Path(coach.__file__).parent
        a = (base/"AGENTS.md").read_text(encoding="utf-8")
        self.assertEqual(a, (base/"CLAUDE.md").read_text(encoding="utf-8"))
        self.assertIn("--no-mark", a)
        self.assertIn("RESEARCH_PROTOCOL.md", a)
        self.assertIn("只在用户明确要求", a)
        self.assertIn("preferences.md", a)
        self.assertIn("大白话", a)
        self.assertIn("不堆砌公式", a)
        self.assertIn("不强制固定格式", a)
        rp = (base/"RESEARCH_PROTOCOL.md").read_text(encoding="utf-8")
        self.assertIn("state/coach_state.json", rp)
        self.assertIn("--mark-analyzed", rp)
        self.assertIn("大白话", rp)
        self.assertIn("本地研究文档", rp)
        self.assertIn("严禁把本地技术报告直接照搬成聊天回复", rp)

    def test_prior_prescription_history_preserved_on_actual_playlist_write(self):
        old = {"schema_version":1,"active_prescription":{"playlist_name":"old","custom":{"cue":"retain"}}, "analyzed":{"a":{"summary":"past"}}}
        self.ledger.write_text(json.dumps(old), encoding="utf-8")
        items=[{"scenario_name":"Synthetic Scene","target_runs":3,
                "target_metric_goal":"10 points","action_cue":"confirm"}]
        playlist_dir=self.root/"playlists";playlist_dir.mkdir()
        with patch.object(coach.sce_parser,"index_sce_files",return_value={}):
            first=coach.write_kovaaks_playlist_and_prescription("AI_Test","focus",items,
                                                               state_path=str(self.ledger),playlists_dirs=[str(playlist_dir)])
            second=coach.write_kovaaks_playlist_and_prescription("AI_Test","next focus",items,
                                                                state_path=str(self.ledger),playlists_dirs=[str(playlist_dir)])
        result=json.loads(self.ledger.read_text(encoding="utf-8"))
        self.assertEqual(result["prescription_history"],[old["active_prescription"],first["active_prescription"]])
        self.assertEqual(result["active_prescription"],second["active_prescription"])
        self.assertEqual(result["analyzed"],old["analyzed"])
        self.assertTrue((playlist_dir/"AI_Test.json").is_file())

    def _write_prescription(self, ledger, *dirs):
        items = [{"scenario_name": "Synthetic Scene", "target_runs": 1,
                  "target_metric_goal": "10 points", "action_cue": "confirm"}]
        with patch.object(coach.sce_parser, "index_sce_files", return_value={}):
            return coach.write_kovaaks_playlist_and_prescription(
                "AI_Test", "focus", items, state_path=str(ledger),
                playlists_dirs=[str(d) for d in dirs],
            )

    def test_equivalent_paths_write_one_playlist_and_the_expected_ledger(self):
        playlists = self.root / "playlists"
        playlists.mkdir()
        alias = self.root / "state" / ".."
        result = self._write_prescription(alias / "state/coach_state.json", alias / "playlists", playlists)
        self.assertEqual(result["playlist_file_paths"], [str(playlists / "AI_Test.json")])
        self.assertEqual(result["state_path"], str(self.ledger))
        self.assertTrue(self.ledger.is_file())
        self.assertTrue((playlists / "AI_Test.json").is_file())

    @unittest.skipUnless(sys.platform == "win32", "Windows junction")
    def test_junction_root_allowed_but_redirected_child_rejected(self):
        import _winapi
        workspace = self.root / "workspace"
        workspace.mkdir()
        alias = self.root / "alias"
        _winapi.CreateJunction(str(workspace), str(alias))
        self.addCleanup(alias.rmdir)
        with patch.object(coach, "BASE_DIR", str(alias)):
            ledger = workspace / "state/coach_state.json"
            result = self._write_prescription(ledger, alias)
            self.assertEqual(result["playlist_file_paths"], [str(workspace / "AI_Test.json")])
            self.assertTrue(ledger.is_file())
        redirected = self.root / "redirected"
        redirected.mkdir()
        child = redirected / "state"
        _winapi.CreateJunction(str(workspace / "state"), str(child))
        self.addCleanup(child.rmdir)
        with patch.object(coach, "BASE_DIR", str(redirected)), self.assertRaises(ValueError):
            self._write_prescription(child / "coach_state.json", redirected)
        self.assertFalse((redirected / "AI_Test.json").exists())

    def test_prescription_rejects_escape_wrong_name_and_non_file_before_writing(self):
        playlists = self.root / "playlists"
        workspace = self.root / "workspace"
        workspace.mkdir()
        with patch.object(coach, "BASE_DIR", str(workspace)):
            for bad in ("../outside.md", "state/../coach_state.json",
                        "state/other.json", "../state/coach_state.json"):
                with self.subTest(path=bad), self.assertRaises(ValueError):
                    self._write_prescription(workspace / bad, playlists)
                self.assertFalse(playlists.exists())
        self.assertFalse((self.root / "outside.md").exists())
        (playlists / "AI_Test.json").mkdir(parents=True)
        with self.assertRaises(ValueError):
            self._write_prescription(self.ledger, playlists)
        self.assertFalse(self.ledger.exists())

    def test_playlist_cannot_overwrite_ledger_via_equivalent_directory(self):
        items = [{"scenario_name": "Synthetic Scene", "target_runs": 1,
                  "target_metric_goal": "10 points", "action_cue": "confirm"}]
        with patch.object(coach.sce_parser, "index_sce_files", return_value={}), self.assertRaises(ValueError):
            coach.write_kovaaks_playlist_and_prescription(
                "coach_state", "focus", items, playlists_dirs=[str(self.root / "state/../state")]
            )
        self.assertFalse(self.ledger.exists())

    def test_playlist_name_guard_on_old_and_new_python(self):
        coach._validate_playlist_name("Aim Practice 03")
        for name in ("CON", "nul.txt", "CON .txt", "COM1", "COM¹", "COM² .txt", "COM³",
                     "LPT¹", "LPT²", "LPT³.json", "A/B", "A\\B", "x:y", "bad.", "..", "trailing "):
            with self.subTest(name=name), self.assertRaises(ValueError):
                coach._validate_playlist_name(name)
