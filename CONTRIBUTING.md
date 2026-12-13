# Contributing

Bug reports, ideas and pull requests are welcome. For anything bigger than a small fix,
open an issue first so we can agree on the approach.

## Setup

You need Rust (the version is pinned in `rust-toolchain.toml`), Node with pnpm, Python 3
and Docker. Use pnpm for `web/` and the plugin, not npm or yarn. The `make` targets are in
the README; run them from the repository root.

To try changes without a Deck, run `make dev` and open http://localhost:8787 (password
`dev-password-123`).

## Before you open a pull request

    make fmt
    make lint
    make test

If you changed an HTTP route or an MCP tool, run `make docs` first and commit the
regenerated files. If you touched the `/proc` code, also run `make test-linux` and
`make e2e`. Changes that only show up on a real game (Proton, code injection) can only be
checked on a Deck: say in the pull request whether you did.

CI runs the same checks, split into the daemon, web, plugin, e2e and docs workflows.

## Releases

Set the same version in `daemon/Cargo.toml` and `package.json`, run `cargo build` so
`Cargo.lock` follows and `make docs` so `docs/openapi.json` follows, and commit. Then push a
tag:

    git tag v0.2.0
    git push origin v0.2.0

The release workflow checks that the tag matches both versions, builds the plugin zip and
publishes a GitHub release with it. The release notes list the commit subjects since the
previous tag, grouped into features, fixes and other changes.

## Rules

`AGENTS.md` holds the project's rules, for people and AI agents alike. The ones that
matter most:

- Keep it simple. Follow the existing code before adding a new pattern.
- No game-specific code. Game names, offsets and addresses go in saved lists and notes.
- Never write to memory the user did not choose, and never freeze a value or enable a
  script when a list or table is loaded.
- Every new route needs the password, a test and an entry in
  `daemon/src/api/tests/features.rs`.
- A new crate or npm package needs a reason in the commit message.

The docs in `docs/dev/` explain how each part works.

## Commits

Use Conventional Commits: `type(scope): summary`, for example
`fix(web): keep the result list's scroll position after Next scan`. Types are `feat`,
`fix`, `perf`, `refactor`, `docs`, `build`, `test`, `chore` and `style`. The scope is
`daemon`, `web`, `plugin`, `e2e` or a feature name; leave it out when a change spans
several.

## Licence

By contributing, you agree that your work is released under the MIT licence.
