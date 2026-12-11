# Settings and security

The settings file, how a change is applied, and what keeps dowserd safe on a home network.

Code: `daemon/src/settings.rs`, `api/settings.rs`, `api/mod.rs` (auth, lockout, open mode,
headers), `platform/mod.rs` (`reexec`, `lan_ips`, `shutdown_signal`), `platform/fs.rs`,
`plugin/main.py`.

## The settings file

`settings.rs` is the one implementation. The Decky plugin uses it through
`dowserd settings get|set|generate-password --settings <file>`; the web UI through
`/api/settings`. The plugin validates nothing itself.

- Keys: `enabled, port, listen, password, require_password, all_users, workers, debugger, mcp,
  mcp_inject, repos, repo_token, hidden`.
- Written 0600 through a temporary file and a rename, and only when something changed.
- Checks: port 1024–65535; listen `all`, `localhost` or a LAN IP of this machine; password at
  least 12 characters with no whitespace (a generated one is 12 random bytes as 16 URL-safe
  characters); workers null or 1 to the CPU count; at most 8 repositories; a token up to 255
  characters; at most 256 hidden patterns of 1–64 characters with no commas.
- On load a bad value falls back to its default, except `listen`, which falls back to
  `localhost`. A saved LAN IP is kept while the network is not up yet (boot). A file that cannot
  be read or is not a JSON object is renamed to `<file>.bad`, and the defaults are used with
  `listen` = `localhost`, never `all`.
- `Settings::launch` turns the file into the daemon's start options (`Launch`): `all` →
  `0.0.0.0`, open mode without `require_password`, uid 1000 unless `all_users`, the debugger
  features off without `debugger`, `mcp-inject` only with `mcp` and `debugger`.
- `enabled` belongs to the plugin (start and stop) and is refused through the API.
- MCP has no settings tool, so an agent cannot widen its own access.

## Applying a change

When a change gives a different `Launch`, the answer says `restart` and `reconnect`. 500 ms later
the daemon releases the process as on SIGTERM (`Engine::shutdown`) and re-executes itself
(`platform::reexec`: `/proc/self/exe`, same argv and environment, same PID, so the plugin keeps
supervising it). From the moment a restart is asked for, attach, pause, jobs and code injection
are refused with `409 conflict` "dowser is stopping".

## Shutdown

On SIGTERM or SIGINT, dowserd stops the job (waiting up to 2.5 s for find what writes), resumes a
paused game, takes out every code patch, and exits within 3.5 s whatever happens. Decky kills a
plugin whose unload takes 5 s, which can freeze the Steam UI, so the plugin sends SIGTERM and
SIGKILLs after 4 s. A reinstall skips unload, so the plugin also stops any old
`plugin/bin/dowserd` before it starts one.

## Authentication

- The password comes from the settings file or `DOWSER_PASSWORD`, never argv: argv is visible to
  every user in `ps`. The repository token likewise comes from the settings file or
  `DOWSER_REPO_TOKEN`.
- `Authorization: Bearer <password>`, compared in constant time, also over its length: the given
  password is padded or cut to the real one's length and the lengths are compared separately.
- After 10 wrong passwords an IP is locked out for 5 minutes. The table is bounded (`moka`), and
  failures are counted with one atomic update per request.
- The password and token are write-only: never in a GET, never logged. A generated password is
  sent once, to the client that asked.
- `GET /api/auth` is open and has its own CORS (`*`, GET only), so the UI can read it at a new
  port. It answers only whether a password is needed and the start time.

## Open mode

`--no-auth`, or Require password off. `/api/*` and `/mcp` need no password, so the daemon has to
stop other web pages from using the user's browser against it:

- no CORS at all;
- only requests whose `Origin` (when sent) matches `Host`;
- only a `Host` that is an IP address, `localhost`, a bare hostname or `*.local`, which blocks
  DNS rebinding through a public domain.

Anyone who reaches the port can then also change every setting. The warnings in the panel and the
Settings screen say so.

## HTTP

- Request bodies at most 64 KB (`/mcp` too). Header read timeout through `hyper`.
- `X-Content-Type-Options: nosniff` and `Referrer-Policy: no-referrer`.
- CORS with a password: any origin on `/api/*`, headers `Authorization` and `Content-Type`, and
  `Access-Control-Allow-Private-Network: true` on preflight, so `pnpm dev` on a PC can connect.
  Safe because auth is a header, not a cookie.
- Plain HTTP: the password and memory traffic are not encrypted. The panel and the Settings
  screen say so.
- Attach refuses dowserd's own PID and, with a uid set, another user's process.
- The UI keeps the password in memory only, and renders API strings as text, never as HTML.
