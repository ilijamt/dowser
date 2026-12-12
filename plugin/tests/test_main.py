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


# The daemon owns the settings file; the panel goes through its `settings` subcommand, so
# these tests run the real binary (`cargo build` first; DOWSERD overrides the path).
DOWSERD = os.environ.get("DOWSERD") or os.path.join(HERE, "..", "..", "target", "debug", "dowserd")


def load(tmp):
    if not os.path.isfile(DOWSERD):
        raise RuntimeError(f"{DOWSERD} is missing: run `cargo build` first")
    stub = types.ModuleType("decky")
    stub.DECKY_PLUGIN_DIR = os.path.join(tmp, "plugin")
    stub.DECKY_PLUGIN_SETTINGS_DIR = os.path.join(tmp, "settings")
    stub.DECKY_PLUGIN_LOG_DIR = os.path.join(tmp, "logs")
    stub.DECKY_PLUGIN_RUNTIME_DIR = os.path.join(tmp, "data")
    stub.logger = mock.MagicMock()
    os.makedirs(os.path.join(stub.DECKY_PLUGIN_DIR, "bin"))
    os.symlink(os.path.abspath(DOWSERD), os.path.join(stub.DECKY_PLUGIN_DIR, "bin", "dowserd"))
    sys.modules["decky"] = stub
    spec = importlib.util.spec_from_file_location(
        "plugin_main", os.path.join(HERE, "..", "..", "main.py")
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
        p2._spawn = self.p._spawn
        run(p2._main())
        self.assertEqual(p2.settings["password"], pw)
        s = run(self.p.get_settings())
        for k in ("enabled", "port", "listen", "password", "require_password", "running", "ips"):
            self.assertIn(k, s)
        self.assertNotIn("restart", s)
        self.assertNotIn("repo_token", s)

    def test_validation_is_the_daemons(self):
        bad = [
            (self.p.set_port, 80),
            (self.p.set_port, "x"),
            (self.p.set_listen, "1.2.3.4"),
            (self.p.set_password, "short"),
            (self.p.set_enabled, "false"),
        ]
        for fn, arg in bad:
            with self.assertRaises(ValueError, msg=(fn.__name__, arg)):
                run(fn(arg))
        run(self.p.set_port(9000))
        run(self.p.set_password("a-long-enough-pw"))
        s = run(self.p.get_settings())
        self.assertEqual((s["port"], s["password"]), (9000, "a-long-enough-pw"))

    def test_an_existing_file_is_kept(self):
        path = self.p._settings_path()
        with open(path, "w") as f:
            json.dump({"enabled": False, "port": 9001, "listen": "9.9.9.9", "password": "x",
                       "repo_token": "ghp_secret", "hidden": ["Foo"]}, f)
        s = run(self.p.get_settings())
        self.assertEqual(s["port"], 9001)
        # A LAN IP that is not up yet (boot) is kept, never widened to "all".
        self.assertEqual(s["listen"], "9.9.9.9")
        self.assertGreaterEqual(len(s["password"]), 12)
        self.assertEqual((s["hidden"], s["hidden_custom"]), (["foo"], True))
        self.assertNotIn("repo_token", s, "the panel never sees the token")
        self.assertIs(s["repo_token_set"], True)
        with open(path) as f:
            self.assertEqual(json.load(f)["repo_token"], "ghp_secret")

    def test_launch_argv_env(self):
        scrubbed = {"LD_LIBRARY_PATH": "/x", "LD_PRELOAD": "y", "PYTHONHOME": "z", "PYTHONPATH": "w",
                    "DOWSER_PASSWORD": "leak", "DOWSER_REPO_TOKEN": "leak", "KEEP": "1"}
        # Set from the web UI's Settings (the panel has no token field).
        self.p._settings_cmd("set", {"repo_token": "ghp_secret"})
        with mock.patch.dict(os.environ, scrubbed):
            run(self.p.set_enabled(True))
        argv, env, _ = self.spawned[-1]
        pw = self.p.settings["password"]
        for k in self.mod.SCRUB_ENV + self.mod.SECRET_ENV:
            self.assertNotIn(k, env)
        self.assertEqual(env["KEEP"], "1")
        self.assertFalse(any(pw in a or "ghp_secret" in a for a in argv))
        self.assertEqual(argv[argv.index("--settings") + 1], self.p._settings_path())
        self.assertEqual(argv[argv.index("--data") + 1], self.mod.decky.DECKY_PLUGIN_RUNTIME_DIR)

    def test_restart_and_death(self):
        run(self.p.set_enabled(True))
        run(self.p.set_port(9001))
        self.assertEqual(len(self.spawned), 2)
        self.assertTrue(self.spawned[0][2].signals)
        run(self.p.set_require_password(False))
        self.assertEqual(len(self.spawned), 3)
        # Nothing the daemon uses: no restart.
        run(self.p.set_password("another-long-pw"))
        self.assertEqual(len(self.spawned), 3, "the password is not required now")
        self.spawned[-1][2].returncode = 2
        self.assertFalse(run(self.p.get_settings())["running"])
        run(self.p.set_port(9002))
        self.assertEqual(len(self.spawned), 3)  # not running: no restart

    def test_generate_password(self):
        pw = self.p.settings["password"]
        s = run(self.p.generate_password())
        self.assertNotEqual(s["password"], pw)
        self.assertGreaterEqual(len(s["password"]), 12)

    def test_a_change_from_the_web_shows_in_the_panel(self):
        path = self.p._settings_path()
        with open(path) as f:
            saved = json.load(f)
        saved["port"] = 9100
        with open(path, "w") as f:
            json.dump(saved, f)
        self.assertEqual(run(self.p.get_settings())["port"], 9100)

    def test_start_stops_a_daemon_left_from_before_a_reinstall(self):
        left = [[4242], [4242], []]
        with mock.patch.object(self.p, "_old_daemons", side_effect=lambda: left.pop(0)), \
                mock.patch.object(self.mod.os, "kill") as kill:
            run(self.p.set_enabled(True))
        kill.assert_called_once_with(4242, self.mod.signal.SIGTERM)
        self.assertEqual(len(self.spawned), 1)


if __name__ == "__main__":
    unittest.main()
