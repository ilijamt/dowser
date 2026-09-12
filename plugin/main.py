import asyncio
import json
import os
import secrets
import signal
import socket
import subprocess

import decky

DEFAULTS = {
    "enabled": False,
    "port": 8787,
    "listen": "all",
    "password": None,
    "require_password": True,
    "all_users": False,
    "workers": None,
}
# Decky's bundled Python sets these; they break the daemon and anything it spawns.
SCRUB_ENV = ("LD_LIBRARY_PATH", "LD_PRELOAD", "PYTHONPATH", "PYTHONHOME")


def lan_ips() -> list[str]:
    """Primary LAN IPv4 first, then other non-loopback IPv4 addresses."""
    ips: list[str] = []
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        try:
            s.connect(("10.255.255.255", 1))  # UDP connect sends no packet
            ips.append(s.getsockname()[0])
        finally:
            s.close()
    except OSError:
        pass
    try:
        for info in socket.getaddrinfo(socket.gethostname(), None, socket.AF_INET):
            ips.append(info[4][0])
    except OSError:
        pass
    try:
        out = subprocess.run(
            ["ip", "-j", "-4", "addr"], capture_output=True, text=True, timeout=2
        ).stdout
        for iface in json.loads(out):
            for a in iface.get("addr_info", []):
                ips.append(a.get("local", ""))
    except (OSError, ValueError, subprocess.SubprocessError):
        pass
    seen: list[str] = []
    for ip in ips:
        if ip and not ip.startswith(("127.", "0.")) and ip not in seen:
            seen.append(ip)
    return seen


def cpu_count() -> int:
    return os.cpu_count() or 1


class Plugin:
    proc = None
    settings = None

    # ---- settings ----
    def _settings_path(self) -> str:
        return os.path.join(decky.DECKY_PLUGIN_SETTINGS_DIR, "settings.json")

    def _load(self) -> dict:
        s = dict(DEFAULTS)
        try:
            with open(self._settings_path()) as f:
                s.update(json.load(f))
        except (OSError, ValueError):
            pass
        if not s.get("password"):
            s["password"] = secrets.token_urlsafe(12)
        self.settings = s
        self._save()
        return s

    def _save(self) -> None:
        d = decky.DECKY_PLUGIN_SETTINGS_DIR
        os.makedirs(d, exist_ok=True)
        tmp = os.path.join(d, "settings.json.tmp")
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w") as f:
            json.dump(self.settings, f)
        os.chmod(tmp, 0o600)
        os.replace(tmp, self._settings_path())

    # ---- process ----
    def _argv(self) -> list[str]:
        s = self.settings
        host = {"all": "0.0.0.0", "localhost": "127.0.0.1"}.get(s["listen"], s["listen"])
        argv = [
            os.path.join(decky.DECKY_PLUGIN_DIR, "bin", "dowserd"),
            "--listen", f"{host}:{s['port']}",
            "--web", os.path.join(decky.DECKY_PLUGIN_DIR, "dist", "web"),
            # Saved lists live outside the plugin folder, so reinstalling keeps them.
            "--data", decky.DECKY_PLUGIN_RUNTIME_DIR,
        ]
        if s["all_users"]:
            argv += ["--uid", "-1"]
        if s["workers"]:
            argv += ["--workers", str(s["workers"])]
        if not s["require_password"]:
            argv.append("--no-auth")
        return argv

    def _env(self) -> dict:
        env = {k: v for k, v in os.environ.items() if k not in SCRUB_ENV}
        if self.settings["require_password"]:
            env["DOWSER_PASSWORD"] = self.settings["password"]
        return env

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

    async def _start(self) -> None:
        if self._running():
            return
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
        p.send_signal(signal.SIGTERM)
        try:
            await asyncio.wait_for(p.wait(), 3)
        except asyncio.TimeoutError:
            p.kill()
            await p.wait()
        decky.logger.info("dowserd stopped")

    async def _apply(self) -> None:
        """Persist, and restart if the daemon is running."""
        self._save()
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
        if self.settings is None:
            self._load()
        return {
            **self.settings,
            "running": self._running(),
            "ips": lan_ips(),
            "cpus": cpu_count(),
        }

    async def set_enabled(self, enabled: bool) -> dict:
        self.settings["enabled"] = bool(enabled)
        self._save()
        if enabled:
            await self._start()
        else:
            await self._stop()
        return await self.get_settings()

    async def set_port(self, port: int) -> dict:
        if isinstance(port, bool) or not isinstance(port, int) or not 1024 <= port <= 65535:
            raise ValueError("port must be 1024-65535")
        self.settings["port"] = port
        await self._apply()
        return await self.get_settings()

    async def set_listen(self, listen: str) -> dict:
        if listen not in ("all", "localhost") and listen not in lan_ips():
            raise ValueError("unknown listen address")
        self.settings["listen"] = listen
        await self._apply()
        return await self.get_settings()

    async def set_password(self, password: str) -> dict:
        if not isinstance(password, str) or len(password) < 12:
            raise ValueError("password must be at least 12 characters")
        if any(c.isspace() for c in password):
            raise ValueError("password must not contain whitespace")
        self.settings["password"] = password
        await self._apply()
        return await self.get_settings()

    async def generate_password(self) -> dict:
        self.settings["password"] = secrets.token_urlsafe(12)
        await self._apply()
        return await self.get_settings()

    async def set_require_password(self, required: bool) -> dict:
        self.settings["require_password"] = bool(required)
        await self._apply()
        return await self.get_settings()

    async def set_all_users(self, all_users: bool) -> dict:
        self.settings["all_users"] = bool(all_users)
        await self._apply()
        return await self.get_settings()

    async def set_workers(self, workers) -> dict:
        if workers is not None and (
            isinstance(workers, bool)
            or not isinstance(workers, int)
            or not 1 <= workers <= cpu_count()
        ):
            raise ValueError(f"workers must be 1-{cpu_count()}")
        self.settings["workers"] = workers
        await self._apply()
        return await self.get_settings()
