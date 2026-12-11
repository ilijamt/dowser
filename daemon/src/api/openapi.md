dowser's HTTP API, served by `dowserd` on the Steam Deck. When it was started with
`--settings` (as the Decky plugin starts it), `/api/settings` reads and changes the same
settings as the Decky panel; a change restarts the daemon.

**Auth.** Every route except `GET /api/auth` needs `Authorization: Bearer <password>`.

After 10 wrong passwords an IP is locked out for 5 minutes (`429 locked_out`). In open
mode (no password, switched off in the Decky panel) no password is asked, CORS is off,
and only requests whose `Origin` (when sent) matches `Host`, for a `Host` that is an IP
address, `localhost`, a bare hostname or `*.local`, are answered (`403 forbidden`
otherwise). The settings routes follow the same rules, so in open mode anyone who reaches
the port can change every setting. `GET /api/auth` is readable from any page (it says only
whether a password is needed and when the daemon started), so the UI can find the daemon
again after a settings change moved it. Plain HTTP: use it on trusted networks only.

**Values.** Addresses are hex strings (`"0x7f12..."`), since JSON numbers lose precision
above 2^53. Values are strings formatted per type, which also keeps NaN and Inf from
breaking JSON. Where a route takes an address it also takes `module+offset`, `$variable`
and a Unity named path, unless it says otherwise.

**Errors.** `{"error": message, "code": kind}`; match on `code`, never on the message:

| code | status | when |
|---|---|---|
| `bad_request` | 400 | the request is wrong (a value, a name, a limit) |
| `not_found` | 404 | no such tab, entry, saved list, ... |
| `conflict` | 409 | the state refuses it (a variable in use, a list order that misses entries, dowser stopping or restarting) |
| `busy` | 409 | a job runs that excludes it |
| `not_attached` | 409 | nothing is attached |
| `process_changed` | 409 | the process was released or replaced while the request ran |
| `failed` | 500 | the OS failed it: reading /proc or the data folder, attaching, pausing, killing |
| `unauthorized` / `locked_out` / `forbidden` | 401 / 429 / 403 | auth, lockout, open mode's same-site rule |

**Answers.** A route with nothing to return answers `204`; one that starts a job answers
`202`, and status `job` follows it.

**Jobs.** One job (a scan, a results file save or load, a pointer job, a trace or a preset
apply) runs at a time. While one runs, `attach`, `detach`, `kill` and `scan` (in any tab)
return `409`, and so do `undo`, `reset`, `results`, `write-all`, saving a scan and closing
the tab for the tab it works on; other tabs stay usable.

**Tabs.** Searches live in tabs, each with its own results, undo, first-scan copy and
saved scans. The per-search routes take `?tab=<id>`; without it they use the first tab.

**Paging.** Paged lists take `?offset=&limit=` and answer `{total, offset, items}`:
`items` from place `offset` of `total`. A limit above a route's maximum is lowered to it.

**Features.** Each operation's tags name the features it needs (`core` when none). A
feature that is off has no routes (`404`); `GET /api/status` lists the enabled ones in
`features`.
