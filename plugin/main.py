import asyncio
import json
import os
import signal
import subprocess

import decky

# Decky's bundled Python sets these; they break the daemon and anything it spawns.
SCRUB_ENV = ("LD_LIBRARY_PATH", "LD_PRELOAD", "PYTHONPATH", "PYTHONHOME")
# Secrets come from the settings file, never from this process's environment.
SECRET_ENV = ("DOWSER_PASSWORD", "DOWSER_REPO_TOKEN")


def _clean_env() -> dict:
    return {k: v for k, v in os.environ.items() if k not in SCRUB_ENV + SECRET_ENV}


class Plugin:
    proc = None
    settings = None

    # ---- settings ----
    # dowserd owns the settings file: it checks every value (the same rules for this panel
    # and its web UI) and writes it 0600. The panel goes through `dowserd settings`, which
    # works whether the daemon runs or not.
    def _settings_path(self) -> str:
        return os.path.join(decky.DECKY_PLUGIN_SETTINGS_DIR, "settings.json")

    def _exe(self) -> str:
        return os.path.join(decky.DECKY_PLUGIN_DIR, "bin", "dowserd")

    def _settings_cmd(self, op: str, changes=None) -> dict:
        """Runs `dowserd settings <op>`; a refused change raises ValueError."""
        try:
            r = subprocess.run(
                [self._exe(), "settings", op, "--settings", self._settings_path()],
                input=json.dumps(changes if changes is not None else {}),
                capture_output=True,
                text=True,
                timeout=10,
                env=_clean_env(),
            )
        except (OSError, subprocess.SubprocessError) as e:
            raise RuntimeError(f"dowserd settings: {e}") from e
        try:
            out = json.loads(r.stdout)
        except ValueError:
            out = {"error": (r.stderr or r.stdout).strip() or f"exit code {r.returncode}"}
        if r.returncode == 1:
            raise ValueError(out.get("error", "refused"))
        if r.returncode != 0 or "error" in out:
            raise RuntimeError(f"dowserd settings: {out.get('error')}")
        restart = out.pop("restart", False)
        self.settings = out
        return {"restart": restart}

    def _load(self) -> dict:
        self._settings_cmd("get")
        return self.settings

    # ---- process ----
    def _argv(self) -> list[str]:
        return [
            self._exe(),
            "--settings", self._settings_path(),
            "--web", os.path.join(decky.DECKY_PLUGIN_DIR, "dist", "web"),
            # Saved lists live outside the plugin folder, so reinstalling keeps them.
            "--data", decky.DECKY_PLUGIN_RUNTIME_DIR,
        ]

    def _env(self) -> dict:
        return _clean_env()

    async def _spawn(self, argv, env, log):
        return await asyncio.create_subprocess_exec(
            *argv, env=env, stdin=asyncio.subprocess.DEVNULL, stdout=log, stderr=log
        )

    def _running(self) -> bool:
        p = self.proc
        if p is None:
            return False
        if p.returncode is None:
            return True
        decky.logger.error(f"dowserd exited with code {p.returncode}")
        self.proc = None
        return False

    def _old_daemons(self) -> list[int]:
        exe = self._exe().encode()
        try:
            entries = os.listdir("/proc")
        except OSError:
            return []
        pids = []
        for d in entries:
            if not d.isdigit():
                continue
            try:
                with open(f"/proc/{d}/cmdline", "rb") as f:
                    argv0 = f.read().split(b"\0", 1)[0]
            except OSError:
                continue
            if argv0 == exe:
                pids.append(int(d))
        return pids

    async def _reap(self) -> None:
        """Stop a dowserd this plugin started before a reinstall: Decky replaces the
        plugin without unloading it, and the old daemon keeps the port."""
        for sig in (signal.SIGTERM, signal.SIGKILL):
            pids = self._old_daemons()
            if not pids:
                return
            decky.logger.warning(f"stopping old dowserd {pids}")
            for pid in pids:
                try:
                    os.kill(pid, sig)
                except ProcessLookupError:
                    pass
            for _ in range(50):
                await asyncio.sleep(0.1)
                if not self._old_daemons():
                    return
        decky.logger.error("could not stop the old dowserd")

    async def _start(self) -> None:
        if self._running():
            return
        await self._reap()
        os.makedirs(decky.DECKY_PLUGIN_LOG_DIR, exist_ok=True)
        with open(os.path.join(decky.DECKY_PLUGIN_LOG_DIR, "dowserd.log"), "ab") as log:
            try:
                self.proc = await self._spawn(self._argv(), self._env(), log)
            except OSError as e:
                self.proc = None
                decky.logger.error(f"failed to start dowserd: {e}")
                return
        decky.logger.info(f"dowserd started, pid {self.proc.pid}")

    async def _stop(self) -> None:
        p = self.proc
        self.proc = None
        if p is None or p.returncode is not None:
            return
        # The process may exit on its own between the checks and a signal.
        try:
            p.send_signal(signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            await asyncio.wait_for(p.wait(), 4)
        except asyncio.TimeoutError:
            try:
                p.kill()
            except ProcessLookupError:
                pass
            await p.wait()
        decky.logger.info("dowserd stopped")

    async def _restart(self) -> None:
        if self._running():
            await self._stop()
            await self._start()

    # ---- lifecycle ----
    async def _main(self):
        self._load()
        if self.settings["enabled"]:
            await self._start()

    async def _unload(self):
        await self._stop()

    # ---- panel methods ----
    async def get_settings(self) -> dict:
        # Read each time: the web UI may have changed the file (dowserd then restarted itself).
        self._load()
        return {**self.settings, "running": self._running()}

    async def _change(self, op: str, changes=None) -> dict:
        if self._settings_cmd(op, changes)["restart"]:
            # dowserd reads its settings at start.
            await self._restart()
        return {**self.settings, "running": self._running()}

    async def _set(self, key: str, value) -> dict:
        return await self._change("set", {key: value})

    async def set_enabled(self, enabled: bool) -> dict:
        self._settings_cmd("set", {"enabled": enabled})
        if self.settings["enabled"]:
            await self._start()
        else:
            await self._stop()
        return await self.get_settings()

    async def set_port(self, port: int) -> dict:
        return await self._set("port", port)

    async def set_listen(self, listen: str) -> dict:
        return await self._set("listen", listen)

    async def set_password(self, password: str) -> dict:
        return await self._set("password", password)

    async def generate_password(self) -> dict:
        return await self._change("generate-password")

    async def set_require_password(self, required: bool) -> dict:
        return await self._set("require_password", required)
