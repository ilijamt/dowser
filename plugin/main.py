import asyncio
import ipaddress
import json
import os
import re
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
    "debugger": True,
    # MCP for AI agents (`--enable mcp`), and its code injection tools (`mcp-inject`).
    "mcp": False,
    "mcp_inject": False,
    # Shared knowledge repositories on GitHub (`--repo owner/name[@branch]`, the first is
    # the default), and the token that uploads to them (DOWSER_REPO_TOKEN, never argv).
    "repos": ["ilijamt/dowser-packs"],
    "repo_token": "",
    # None follows the default list shipped with the daemon (hidden.txt); a list replaces it.
    "hidden": None,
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


def _bool(v):
    if not isinstance(v, bool):
        raise ValueError("must be true or false")
    return v


def _port(v):
    if isinstance(v, bool) or not isinstance(v, int) or not 1024 <= v <= 65535:
        raise ValueError("port must be 1024-65535")
    return v


def _listen(v):
    if v not in ("all", "localhost") and v not in lan_ips():
        raise ValueError("unknown listen address")
    return v


def _password(v):
    if not isinstance(v, str) or len(v) < 12:
        raise ValueError("password must be at least 12 characters")
    if any(c.isspace() for c in v):
        raise ValueError("password must not contain whitespace")
    return v


def _workers(v):
    if v is not None and (isinstance(v, bool) or not isinstance(v, int) or not 1 <= v <= cpu_count()):
        raise ValueError(f"workers must be 1-{cpu_count()}")
    return v


MAX_HIDDEN = 256


def default_hidden() -> list[str]:
    """The daemon's built-in list, shipped next to it as hidden.txt."""
    try:
        with open(os.path.join(decky.DECKY_PLUGIN_DIR, "hidden.txt")) as f:
            lines = f.read().splitlines()
    except OSError:
        return []
    out = []
    for line in lines:
        line = line.strip().lower()
        if line and not line.startswith("#") and line not in out:
            out.append(line)
    return out


def _hidden(v):
    if v is None:
        return None
    if not isinstance(v, list) or len(v) > MAX_HIDDEN:
        raise ValueError(f"hidden processes must be a list of at most {MAX_HIDDEN}")
    out = []
    for p in v:
        if not isinstance(p, str):
            raise ValueError("a hidden process must be text")
        p = p.strip().lower()
        if not 1 <= len(p) <= 64 or "," in p or not p.isprintable():
            raise ValueError("a hidden process is 1-64 characters, without commas")
        if p not in out:
            out.append(p)
    # The default list again: follow it, so later defaults still apply.
    return None if out == default_hidden() else out


REPO_PART = re.compile(r"[A-Za-z0-9_.-]+")


MAX_REPOS = 8


def _repo(v):
    if not isinstance(v, str):
        raise ValueError("a repository must be text")
    v = v.strip()
    repo, _, branch = v.partition("@")
    owner, _, name = repo.partition("/")
    ok = all(REPO_PART.fullmatch(p) and not p.startswith(".") for p in (owner, name))
    if "@" in v:
        ok = ok and re.fullmatch(r"[A-Za-z0-9_./-]+", branch) and ".." not in branch
    if not ok:
        raise ValueError("a repository is owner/name or owner/name@branch")
    return v


def _repos(v):
    if not isinstance(v, list) or len(v) > MAX_REPOS:
        raise ValueError(f"repositories must be a list of at most {MAX_REPOS}")
    out = []
    for r in map(_repo, v):
        if r.lower() not in (o.lower() for o in out):
            out.append(r)
    return out


def _repo_token(v):
    if not isinstance(v, str):
        raise ValueError("the token must be text")
    v = v.strip()
    if len(v) > 255 or not all(c.isprintable() and not c.isspace() for c in v):
        raise ValueError("the token is up to 255 characters without spaces")
    return v


def _listen_saved(v):
    # At boot the network may not be up yet, so a saved LAN IP is kept if it is an
    # address at all; a wrong one only fails to bind, it never widens what listens.
    if v in ("all", "localhost"):
        return v
    try:
        ipaddress.IPv4Address(v)
    except (ValueError, TypeError):
        raise ValueError("unknown listen address")
    return v


# A saved value that fails its check falls back to this, not to DEFAULTS, where
# DEFAULTS would expose more than the user chose.
LOAD_FALLBACK = {"listen": "localhost"}

VALIDATORS = {
    "enabled": _bool,
    "port": _port,
    "listen": _listen,
    "password": _password,
    "require_password": _bool,
    "all_users": _bool,
    "workers": _workers,
    "debugger": _bool,
    "mcp": _bool,
    "mcp_inject": _bool,
    "repos": _repos,
    "repo_token": _repo_token,
    "hidden": _hidden,
}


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
                saved = json.load(f)
        except (OSError, ValueError):
            saved = {}
        if not isinstance(saved, dict):
            saved = {}
        # A hand-edited value must not reach argv.
        for k, check in VALIDATORS.items():
            if k in saved:
                if k == "listen":
                    check = _listen_saved
                try:
                    s[k] = check(saved[k])
                except ValueError:
                    s[k] = LOAD_FALLBACK.get(k, DEFAULTS[k])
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
        if not s["debugger"]:
            argv += ["--disable", "trace,catchers,scripts,speedhack,unrandomizer"]
        if s["hidden"] is not None:
            argv += ["--hide", ",".join(s["hidden"])]
        if s["mcp"]:
            # Code injection for agents needs the ptrace features as well.
            inject = s["mcp_inject"] and s["debugger"]
            argv += ["--enable", "mcp,mcp-inject" if inject else "mcp"]
        for r in s["repos"]:
            argv += ["--repo", r]
        return argv

    def _env(self) -> dict:
        env = {k: v for k, v in os.environ.items() if k not in SCRUB_ENV}
        if self.settings["require_password"]:
            env["DOWSER_PASSWORD"] = self.settings["password"]
        env.pop("DOWSER_REPO_TOKEN", None)
        if self.settings["repos"] and self.settings["repo_token"]:
            env["DOWSER_REPO_TOKEN"] = self.settings["repo_token"]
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

    def _old_daemons(self) -> list[int]:
        exe = os.path.join(decky.DECKY_PLUGIN_DIR, "bin", "dowserd").encode()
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
        p.send_signal(signal.SIGTERM)
        try:
            await asyncio.wait_for(p.wait(), 5)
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
        hidden = self.settings["hidden"]
        token = self.settings["repo_token"]
        return {
            **{k: v for k, v in self.settings.items() if k != "repo_token"},
            # The token is never sent back to the panel, only whether there is one.
            "repo_token_set": bool(token),
            "hidden": default_hidden() if hidden is None else hidden,
            "hidden_custom": hidden is not None,
            "running": self._running(),
            "ips": lan_ips(),
            "cpus": cpu_count(),
        }

    async def _set(self, key: str, value) -> dict:
        self.settings[key] = VALIDATORS[key](value)
        await self._apply()
        return await self.get_settings()

    async def set_enabled(self, enabled: bool) -> dict:
        self.settings["enabled"] = _bool(enabled)
        self._save()
        if enabled:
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
        return await self._set("password", secrets.token_urlsafe(12))

    async def set_require_password(self, required: bool) -> dict:
        return await self._set("require_password", required)

    async def set_all_users(self, all_users: bool) -> dict:
        return await self._set("all_users", all_users)

    async def set_workers(self, workers) -> dict:
        return await self._set("workers", workers)

    async def set_debugger(self, debugger: bool) -> dict:
        return await self._set("debugger", debugger)

    async def set_mcp(self, mcp: bool) -> dict:
        return await self._set("mcp", mcp)

    async def set_mcp_inject(self, inject: bool) -> dict:
        return await self._set("mcp_inject", inject)

    async def set_repos(self, repos: list) -> dict:
        """The whole list of shared repositories, the default first."""
        return await self._set("repos", repos)

    async def set_repo_token(self, token: str) -> dict:
        """A GitHub token that may open pull requests; empty removes it."""
        return await self._set("repo_token", token)

    async def set_hidden(self, hidden) -> dict:
        """The whole list of hidden process patterns; None goes back to the default."""
        return await self._set("hidden", hidden)
