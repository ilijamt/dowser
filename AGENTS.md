# AGENTS.md

dowser is a memory scanner for the Steam Deck that aims at Cheat Engine parity. `dowserd` is a
headless Rust daemon (`daemon/`). It runs on the Deck as root, scans the game's memory on every
core, and serves a password-protected HTTP API, an MCP endpoint and the web UI (`web/`: Vue 3,
Pinia, OpenVue). A Decky plugin (`main.py`, `plugin/`) starts and stops it. Users drive it from a browser
on another device.

## Rules

- **KISS and YAGNI.** Write the simplest thing that works. Add an abstraction only when several
  concrete implementations need it.
- Study the existing code first and follow its patterns. Extend shared modules instead of
  adding a parallel solution.
- Cargo for the daemon, **pnpm** for `web/` and the plugin. Never npm or yarn. Run `make` targets
  from the repo root.
- All code, comments and strings are in English.
- **No game-specific code.** Game names, offsets and addresses go in saved lists and the
  knowledge notes, never in code. Engine support (Unity IL2CPP, Photon Quantum) must work for
  any game on that engine.
- Only `daemon/src/platform/` calls the OS. Code outside it never names an OS.
- Add a crate or an npm package only with a reason, and give that reason in the commit message.
  UI dependencies need a permissive licence: OpenVue, never PrimeVue.
- Minimal comments. A comment explains why; the code shows what. Change or delete a comment
  in the same edit as its code.

### Live game safety

- Scans never stop the game with ptrace. Only pause, find what writes and code patches stop it.
- Write only to addresses the user chose. A write through `/proc/<pid>/mem` succeeds even on
  read-only memory.
- Code patches (catchers, scripts, speedhack, unrandomizer) come out on detach, on attaching
  to another process and on SIGTERM. Refuse them while a job runs (`409 busy`) or while the
  game is paused (`409 conflict`).
- Loading a list or importing a table never freezes a value and never enables a script.
- One job at a time: a scan, a pointer job, a trace or a preset. Every other job gets `409`.
- Blocking work never runs on the async runtime. Use the rayon pool or `spawn_blocking`.

### Security

- The password and the repository token never appear in argv, logs or a GET response. Memory
  contents are never logged.
- Every route that touches memory or settings needs the password. Open mode keeps its
  `Origin` and `Host` checks.
- The UI renders API strings as text, never as HTML.
- No MCP tool changes settings.

## When the work is done

Run `make fmt`, `make lint` and `make test`, in that order, without being asked. Run `make docs`
first if you changed a route or an MCP tool. If a check can't run here (Docker, the Deck), name
what is still unchecked. Then propose a commit message in chat. Never run `git commit` or
`git push` unless the user asks.

## Writing style (docs, comments, commits, UI text)

- Plain, literal, short sentences. No metaphors or drama.
- Write the final state, not the edit history. Don't write "previously", "moved from" or
  "now uses".
- The UI uses Cheat Engine's terms: Byte, 2 Bytes, 4 Bytes, Float, Double, First scan, Next
  scan, Address list, Find what writes. Pointer paths are written `[[base]+o1]+o2`.

## Commands (from root)

| Command | Purpose |
| --- | --- |
| `make fmt` | `cargo fmt` |
| `make lint` | fmt check, then clippy with every feature combination |
| `make test` | type check web and plugin, Rust tests with and without default features, plugin tests |
| `make docs` | regenerate `docs/openapi.json` and `docs/mcp-tools.json` |
| `make test-linux` | Rust tests in Docker, for the `/proc` code |
| `make e2e` | end-to-end test against a real process in Docker |
| `make dev` | daemon, UI and a test target in Docker at `localhost:8787` |
| `make plugin` | static musl daemon, UI and plugin, zipped into `build/dowser.zip` |
| `make deck-dev` | run this build's daemon on the Deck on port 8788, until Ctrl+C |

- Memory logic is tested against the fake memory (cargo feature `fake`), which runs on any OS.
  API tests drive the router with it. Each route needs a test and an entry in
  `api/tests/features.rs`.

## Adding a feature

1. Add a variant to `Feature` in `daemon/src/features.rs`, with `built()` if it needs a cargo
   feature and `requires()` if it needs another feature.
2. Put its operations in `daemon/src/engine/<feature>.rs` and its state in a field of its own on
   `State`. Release what it holds in `State::released`. Its status fields are `Option`s, left
   out when the feature is off.
3. Put its routes in `daemon/src/api/<feature>.rs`. Every handler gets a doc comment and
   `#[utoipa::path]`, and is registered with `routes!()` plus one line in `FEATURE_ROUTES`.
   Then run `make docs`.
4. Add the routes to `ROUTES` in `api/tests/features.rs` and the tests to
   `api/tests/<feature>.rs`.
5. In the UI, add it to `Feature` (`web/src/api.ts`) and a getter in `can`
   (`web/src/actions.ts`). While the feature is off, its cards, buttons and store requests stay
   hidden.

## Web UI

- Device order: a desktop browser first, then an 11-inch iPad (touch, Safari), then a phone,
  which only has to stay usable.
- The scan, change, next-scan loop comes first. It must stay fast and keyboard friendly, and
  must not lose the user's place.
- One filled button per card. Stop shows only while its job runs. Anything that can't be undone
  on a live game asks first; anything else acts at once and offers Undo.
- Full keyboard use, visible focus, WCAG AA contrast in light and dark, labelled controls, and
  state changes announced.
- Cards reach each other only through `actions.ts`. Feature checks go through `can`.

## Commits

`type(scope): summary`, one short line, plus a body only when the reason isn't obvious. Types:
`feat`, `fix`, `perf`, `refactor`, `docs`, `build`, `test`, `chore`, `style`. Scope is
`daemon`, `web`, `plugin`, `e2e`, or a feature name (`mcp`, `unity`). Leave the scope out when a
change spans several.

## Gotchas

- `docs/openapi.json` and `docs/mcp-tools.json` are generated. `make test` fails while they are
  stale. Change the code they come from, never the files.
- `make lint` and `make test` also build without default features, so code that needs
  `debugger`, `mcp` or `repo` must be gated behind that cargo feature.
- The Deck binary is static musl, built in Docker. glibc and musl disagree on ptrace's request
  type, so `platform/linux/ptrace.rs` aliases it.
- Docker on Apple Silicon emulates amd64, which changes `/proc/<pid>/maps` and makes debug
  registers unreliable. Run e2e natively. Proton, Wine and real games can only be checked on a
  Deck. Say so instead of claiming they work.
- Only one tracer can attach to a process. Detach the plugin's dowserd from the game before
  `make deck-dev`.
- The plugin validates nothing itself. It reads and changes settings only through
  `dowserd settings`, so the panel and the web UI share one validator.
- The plugin store builds the repo root with the Decky CLI. `main.py`, `plugin.json`,
  `package.json` and `pnpm-lock.yaml` stay at the root, and `backend/` builds `bin/dowserd`.
- The MCP server instructions must stay under 2 KB. Claude Code keeps only the first 2 KB, and
  a test checks the size.
- pnpm enforces a minimum release age. Widen a version range instead of adding an exclusion.

## Docs

| Task touches | Doc |
| --- | --- |
| building, trying it without a Deck, feature status | `README.md` |
| API rules: auth, errors, jobs, paging | `daemon/src/api/openapi.md` |
| HTTP routes | `docs/openapi.json` (generated) |
| MCP tools | `docs/mcp-tools.json` (generated) |
| end-to-end tests and checks on the Deck | `e2e/README.md` |
| scans, types, results, saved results files | `docs/dev/scanner.md` |
| locations, pointer map and scan, variables, saved lists | `docs/dev/pointers.md` |
| ptrace, find what writes, catchers, scripts, speedhack, unrandomizer | `docs/dev/code-injection.md` |
| IL2CPP layouts, named paths, dictionaries, copies, Photon Quantum | `docs/dev/unity-il2cpp.md` |
| the settings file, restart, auth, open mode | `docs/dev/settings-and-security.md` |

## Changing this file

Read `docs/dev/agents-md.md` first. A line belongs here only if an agent would otherwise break a
rule it can't see in the code. `make test` fails when this file is over 10 KB or names a path
that does not exist.
