# dowser

A memory scanner for Linux games, made for the Steam Deck.

The daemon, `dowserd`, runs on the Deck or any other x86-64 Linux machine. It scans the
game's memory on every core and serves a web UI, which you open in a browser on another
device. On the Deck, a Decky plugin starts and stops it. The Decky panel has the basics
(enable, port, listen address, password); everything else is on the web UI's Settings
screen.

## What it does

- Value scans in the style of Cheat Engine: every numeric type, byte arrays with
  wildcards, UTF-8 and UTF-16 strings, all types at once; exact, range, unknown initial
  value, changed, increased by and the rest; undo, compare to first scan, saved scans,
  several search tabs.
- An address list with freeze, groups, `module+offset` addresses, pointer paths and
  variables.
- Pointer scans and rescans, to find a value again after the game restarts.
- A memory viewer with a hex editor, a disassembler and a structure dissector.
- Find what writes / accesses an address.
- Code injection (64-bit x86 games): pointer catchers, Cheat Engine's Auto Assembler
  scripts, `.CT` table import and export, a speedhack for Proton games, and an
  unrandomizer.
- Unity IL2CPP games: classes, fields and objects by name, named paths that survive game
  updates, a dictionary and list editor, edit presets, and Photon Quantum support.
- Per-game notes and saved lists, shared through GitHub repositories.
- An MCP endpoint for AI agents (opt-in).

Optional features can be switched off with `dowserd --disable <list>`; the UI hides what
the daemon does not offer.

## Build

You need Rust (the version is pinned in `rust-toolchain.toml`), Node with pnpm, and Docker.

| command | what it does |
|---|---|
| `make build` | daemon for the host, web UI into `dist/web`, QAM panel into `dist/index.js` |
| `make daemon-linux` | static linux/amd64 daemon into `bin/dowserd`, built in Docker with `backend/Dockerfile` |
| `make test` | Rust tests (also without default features), TypeScript checks, plugin unit tests |
| `make docs` | regenerate `docs/openapi.json` (the HTTP API) and `docs/mcp-tools.json` (the MCP tools); `make test` fails while they are stale |
| `make lint` | `cargo fmt --check`, `clippy -D warnings`, TypeScript checks |
| `make test-linux` | the `/proc` tests, in Docker |
| `make e2e` | end-to-end test against a real process in Docker |
| `make dev` | daemon + UI + a test target in Docker on http://localhost:8787 |
| `make plugin` | Decky plugin zip in `build/dowser.zip` |
| `make deck-dev` | copy the daemon to the Deck and run it there (port 8788, no password) until Ctrl+C, without reinstalling the plugin |
| `make deck-targets` | copy the test programs for code injection checks to the Deck (`e2e/README.md`) |

## Try it without a Deck

`make dev`, then open http://localhost:8787 with the password `dev-password-123` and
attach to `target`. It holds an int32 counter (123456) and a float32 (87.5). Change the
counter from another terminal with `docker exec dowser-dev sh -c 'echo inc > /tmp/ctl'`;
`echo print > /tmp/ctl` and `docker logs --tail 1 dowser-dev` show its values.

To work on a real game's memory away from the Deck, `cargo run --release --example snapshot -- <dir>`
serves the API and UI over a memory snapshot: a folder with `maps`, `process.txt` and
`mem/<start>-<end>.bin` per readable region (copied from the Deck with `GET /api/memory`).
Writes stay in memory and code injection is simulated. `DOWSER_DISABLE`, `DOWSER_ENABLE`
and `DOWSER_DATA` in the environment work as `--disable`, `--enable` and `--data`.

## AI agents (MCP)

Switch on "AI agent access (MCP)" in dowser's Settings (`dowserd --enable mcp`), then
connect an MCP client with the password as a Bearer token:

    claude mcp add --transport http dowser http://<deck>:8787/mcp --header "Authorization: Bearer <password>"

Without a password, leave out `--header`. The client must then use the Deck's IP address,
`localhost`, a bare hostname or a `.local` name, and anyone on your network can use it.

Code injection tools also need "Let agents inject code" (`--enable mcp,mcp-inject`). Every
tool is listed in `docs/mcp-tools.json`.

## Docs

- `docs/openapi.json`: the HTTP API.
- `docs/dev/`: how the scanner, pointers, code injection, Unity IL2CPP support and
  settings work.
- `CONTRIBUTING.md`: how to send a change.
- `AGENTS.md`: rules for working on the code, for people and AI agents.

## License

MIT, see [LICENSE](LICENSE).
