import asyncio
import importlib.util
import json
import os
import stat
import sys
import tempfile
import types
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))


def load(tmp):
    stub = types.ModuleType("decky")
    stub.DECKY_PLUGIN_DIR = os.path.join(tmp, "plugin")
    stub.DECKY_PLUGIN_SETTINGS_DIR = os.path.join(tmp, "settings")
    stub.DECKY_PLUGIN_LOG_DIR = os.path.join(tmp, "logs")
    stub.DECKY_PLUGIN_RUNTIME_DIR = os.path.join(tmp, "data")
    stub.logger = mock.MagicMock()
    sys.modules["decky"] = stub
    spec = importlib.util.spec_from_file_location(
        "plugin_main", os.path.join(HERE, "..", "main.py")
    )
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def run(coro):
    return asyncio.run(coro)


class FakeProc:
    def __init__(self):
        self.returncode = None
        self.pid = 42
        self.signals = []

    def send_signal(self, s):
        self.signals.append(s)
        self.returncode = 0

    def kill(self):
        self.returncode = -9

    async def wait(self):
        return self.returncode


class PluginTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.mod = load(self._tmp.name)
        self.p = self.mod.Plugin()
        self.spawned = []

        async def spawn(argv, env, log):
            proc = FakeProc()
            self.spawned.append((argv, env, proc))
            return proc

        self.p._spawn = spawn
        run(self.p._main())

    def test_first_run_password_and_mode(self):
        pw = self.p.settings["password"]
        self.assertGreaterEqual(len(pw), 12)
        path = self.p._settings_path()
        self.assertEqual(stat.S_IMODE(os.stat(path).st_mode), 0o600)
        p2 = self.mod.Plugin()
        run(p2._main())
        self.assertEqual(p2.settings["password"], pw)

    def test_validation(self):
        bad = [
            (self.p.set_port, 80),
            (self.p.set_port, 70000),
            (self.p.set_port, "x"),
            (self.p.set_listen, "1.2.3.4"),
            (self.p.set_password, "short"),
            (self.p.set_password, "has space in it!!"),
            (self.p.set_workers, 0),
            (self.p.set_workers, self.mod.cpu_count() + 1),
            (self.p.set_enabled, "false"),
            (self.p.set_require_password, 0),
            (self.p.set_all_users, "no"),
            (self.p.set_debugger, "false"),
            (self.p.set_mcp, 1),
            (self.p.set_mcp_inject, "yes"),
            (self.p.set_repos, "a/b"),
            (self.p.set_repos, ["owner"]),
            (self.p.set_repos, ["a/b/c"]),
            (self.p.set_repos, ["a/.b"]),
            (self.p.set_repos, ["a/b@x..y"]),
            (self.p.set_repos, ["a/b --data /"]),
            (self.p.set_repos, [""]),
            (self.p.set_repos, ["a/b"] * 9),
            (self.p.set_repo_token, "has space"),
            (self.p.set_repo_token, 5),
        ]
        for fn, arg in bad:
            with self.assertRaises(ValueError, msg=(fn.__name__, arg)):
                run(fn(arg))
        run(self.p.set_port(9000))
        run(self.p.set_workers(None))
        run(self.p.set_password("a-long-enough-pw"))
        self.assertEqual(self.p.settings["port"], 9000)

    def test_load_validates(self):
        path = self.p._settings_path()
        with open(path, "w") as f:
            json.dump({"port": 80, "listen": "9.9.9.9", "enabled": "false", "workers": 0,
                       "all_users": True, "debugger": 1, "password": "x",
                       "hidden": ["ok", "a,b"]}, f)
        s = self.mod.Plugin()._load()
        self.assertEqual(s["port"], 8787)
        # A LAN IP that is not up yet (boot) is kept, never widened to "all".
        self.assertEqual(s["listen"], "9.9.9.9")
        self.assertIs(s["enabled"], False)
        self.assertIsNone(s["workers"])
        self.assertIs(s["debugger"], True)
        self.assertIs(s["all_users"], True)
        self.assertIsNone(s["hidden"])
        self.assertGreaterEqual(len(s["password"]), 12)
        with open(path, "w") as f:
            json.dump({"listen": "not an address"}, f)
        self.assertEqual(self.mod.Plugin()._load()["listen"], "localhost")
        with open(path, "w") as f:
            f.write("[1]")
        self.assertEqual(self.mod.Plugin()._load()["port"], 8787)

    def test_debugger_flag(self):
        self.assertNotIn("--disable", self.p._argv())
        run(self.p.set_debugger(False))
        argv = self.p._argv()
        self.assertEqual(argv[argv.index("--disable") + 1], "trace,catchers,scripts,speedhack,unrandomizer")
        run(self.p.set_debugger(True))
        self.assertNotIn("--disable", self.p._argv())

    def test_mcp_flags(self):
        self.assertNotIn("--enable", self.p._argv())
        run(self.p.set_mcp_inject(True))
        self.assertNotIn("--enable", self.p._argv(), "inject alone does nothing")
        run(self.p.set_mcp(True))
        argv = self.p._argv()
        self.assertEqual(argv[argv.index("--enable") + 1], "mcp,mcp-inject")
        run(self.p.set_debugger(False))
        argv = self.p._argv()
        self.assertEqual(argv[argv.index("--enable") + 1], "mcp")
        run(self.p.set_mcp(False))
        self.assertNotIn("--enable", self.p._argv())

    def test_repos(self):
        argv = self.p._argv()
        self.assertEqual(argv[argv.index("--repo") + 1], "ilijamt/dowser-packs", "the default")
        self.assertNotIn("DOWSER_REPO_TOKEN", self.p._env())
        s = run(self.p.set_repos([" someone/packs@main ", "ilijamt/dowser-packs", "SOMEONE/packs@main"]))
        self.assertEqual(s["repos"], ["someone/packs@main", "ilijamt/dowser-packs"])
        argv = self.p._argv()
        self.assertEqual(
            [argv[i + 1] for i, a in enumerate(argv) if a == "--repo"],
            ["someone/packs@main", "ilijamt/dowser-packs"],
        )
        s = run(self.p.set_repo_token("ghp_secret"))
        self.assertNotIn("ghp_secret", " ".join(self.p._argv()), "the token never goes on argv")
        self.assertEqual(self.p._env()["DOWSER_REPO_TOKEN"], "ghp_secret")
        self.assertNotIn("repo_token", s, "the panel never sees the token")
        self.assertIs(s["repo_token_set"], True)
        run(self.p.set_repos([]))
        self.assertNotIn("--repo", self.p._argv())
        self.assertNotIn("DOWSER_REPO_TOKEN", self.p._env(), "no repository, no token")
        s = run(self.p.set_repo_token(""))
        self.assertIs(s["repo_token_set"], False)

    def test_hidden_processes(self):
        os.makedirs(self.mod.decky.DECKY_PLUGIN_DIR, exist_ok=True)
        with open(os.path.join(self.mod.decky.DECKY_PLUGIN_DIR, "hidden.txt"), "w") as f:
            f.write("# comment\nsteam\n\nWine*-preloader\n")
        s = run(self.p.get_settings())
        self.assertEqual(s["hidden"], ["steam", "wine*-preloader"])
        self.assertIs(s["hidden_custom"], False)
        self.assertNotIn("--hide", self.p._argv())

        s = run(self.p.set_hidden(["steam", " MyHelper ", "steam"]))
        self.assertEqual(s["hidden"], ["steam", "myhelper"])
        self.assertIs(s["hidden_custom"], True)
        argv = self.p._argv()
        self.assertEqual(argv[argv.index("--hide") + 1], "steam,myhelper")

        # Nothing hidden is a choice too, and is passed as an empty list.
        run(self.p.set_hidden([]))
        argv = self.p._argv()
        self.assertEqual(argv[argv.index("--hide") + 1], "")

        # The default list again, or None, follows the default.
        s = run(self.p.set_hidden(["steam", "wine*-preloader"]))
        self.assertIs(s["hidden_custom"], False)
        run(self.p.set_hidden(["x"]))
        s = run(self.p.set_hidden(None))
        self.assertIs(s["hidden_custom"], False)
        self.assertNotIn("--hide", self.p._argv())

        for bad in ["steam", ["a,b"], [""], [1], ["x" * 65], ["x"] * 257, ["tab\there"]]:
            with self.assertRaises(ValueError, msg=bad):
                run(self.p.set_hidden(bad))

    def test_launch_argv_env(self):
        scrubbed = {"LD_LIBRARY_PATH": "/x", "LD_PRELOAD": "y", "PYTHONHOME": "z", "PYTHONPATH": "w", "KEEP": "1"}
        with mock.patch.dict(os.environ, scrubbed):
            run(self.p.set_enabled(True))
        argv, env, _ = self.spawned[-1]
        pw = self.p.settings["password"]
        self.assertEqual(env["DOWSER_PASSWORD"], pw)
        for k in self.mod.SCRUB_ENV:
            self.assertNotIn(k, env)
        self.assertEqual(env["KEEP"], "1")
        self.assertFalse(any(pw in a for a in argv))
        self.assertIn("0.0.0.0:8787", argv)
        self.assertNotIn("--uid", argv)
        self.assertNotIn("--workers", argv)
        self.assertEqual(argv[argv.index("--data") + 1], self.mod.decky.DECKY_PLUGIN_RUNTIME_DIR)

    def test_no_password_mode(self):
        run(self.p.set_require_password(False))
        run(self.p.set_enabled(True))
        argv, env, _ = self.spawned[-1]
        self.assertIn("--no-auth", argv)
        self.assertNotIn("DOWSER_PASSWORD", env)
        run(self.p.set_require_password(True))
        argv, env, _ = self.spawned[-1]
        self.assertNotIn("--no-auth", argv)
        self.assertEqual(env["DOWSER_PASSWORD"], self.p.settings["password"])

    def test_listen_mapping_and_flags(self):
        run(self.p.set_listen("localhost"))
        self.assertIn("127.0.0.1:8787", self.p._argv())
        with mock.patch.object(self.mod, "lan_ips", return_value=["192.168.1.5"]):
            run(self.p.set_listen("192.168.1.5"))
        self.assertIn("192.168.1.5:8787", self.p._argv())
        run(self.p.set_all_users(True))
        run(self.p.set_workers(1))
        argv = self.p._argv()
        self.assertEqual(argv[argv.index("--uid") + 1], "-1")
        self.assertEqual(argv[argv.index("--workers") + 1], "1")

    def test_restart_and_death(self):
        run(self.p.set_enabled(True))
        run(self.p.set_port(9001))
        self.assertEqual(len(self.spawned), 2)
        self.assertTrue(self.spawned[0][2].signals)
        self.spawned[-1][2].returncode = 2
        self.assertFalse(run(self.p.get_settings())["running"])
        run(self.p.set_port(9002))
        self.assertEqual(len(self.spawned), 2)  # not running: no restart

    def test_start_stops_a_daemon_left_from_before_a_reinstall(self):
        left = [[4242], [4242], []]
        with mock.patch.object(self.p, "_old_daemons", side_effect=lambda: left.pop(0)), \
                mock.patch.object(self.mod.os, "kill") as kill:
            run(self.p.set_enabled(True))
        kill.assert_called_once_with(4242, self.mod.signal.SIGTERM)
        self.assertEqual(len(self.spawned), 1)


if __name__ == "__main__":
    unittest.main()
