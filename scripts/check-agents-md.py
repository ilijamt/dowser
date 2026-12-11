#!/usr/bin/env python3
"""Fails when AGENTS.md is over its size limit, or when AGENTS.md or a docs/dev file names a
backticked path that does not exist (docs/dev/agents-md.md)."""

import re
import subprocess
import sys
from pathlib import Path

LIMIT = 10_000
EXTS = (".rs", ".ts", ".vue", ".md", ".py", ".json", ".toml", ".txt", ".sh", ".yml", ".yaml")

root = Path(__file__).resolve().parent.parent
tracked = subprocess.run(
    ["git", "ls-files", "--cached", "--others", "--exclude-standard"],
    cwd=root,
    capture_output=True,
    text=True,
    check=True,
).stdout.split()
dirs = {str(Path(p).parent) for p in tracked} | {
    str(parent) for p in tracked for parent in Path(p).parents
}


def is_path(s: str) -> bool:
    if any(c in s for c in " <>{}*|$:") or s.startswith(("/", ".", "-", "@")):
        return False
    if s.replace("/", "_").isupper():  # a constant such as `PTRACE_GET/SET_...`
        return False
    return "/" in s or s.endswith(EXTS)


def ignored(s: str) -> bool:
    """A build output (`build/dowser.zip`) is named on purpose and never tracked."""
    return subprocess.run(["git", "check-ignore", "-q", s], cwd=root).returncode == 0


def exists(s: str) -> bool:
    s = s.rstrip("/")
    if s in tracked or s in dirs or ignored(s):
        return True
    # A path relative to its area (`api/tests/features.rs`, `engine/hooks.rs`) passes when a
    # tracked path ends with it.
    return any(p.endswith("/" + s) for p in tracked) or any(d.endswith("/" + s) for d in dirs)


errors = []
agents = root / "AGENTS.md"
if agents.stat().st_size > LIMIT:
    errors.append(f"AGENTS.md: {agents.stat().st_size} bytes, over the {LIMIT} byte limit")

for doc in [agents, *sorted((root / "docs/dev").glob("*.md"))]:
    text = re.sub(r"```.*?```", "", doc.read_text(), flags=re.S)
    for ref in sorted(set(re.findall(r"`([^`\n]+)`", text))):
        if is_path(ref) and not exists(ref):
            errors.append(f"{doc.relative_to(root)}: `{ref}` does not exist")

for e in errors:
    print(e, file=sys.stderr)
sys.exit(1 if errors else 0)
