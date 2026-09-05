# dowser

A memory scanner for Linux games, made for the Steam Deck.

The daemon, `dowserd`, runs on the Deck or any other x86-64 Linux machine. It scans the
game's memory on every core and serves a web UI, which you open in a browser on another
device. On the Deck, a Decky plugin starts and stops it and holds its settings.

## What it does

- Value scans in the style of Cheat Engine: every numeric type; exact, range, unknown
  initial value, changed, increased by and the rest.
- An address list with freeze.

## Build

You need Rust (the version is pinned in `rust-toolchain.toml`), Node with pnpm, and Docker.

| command | what it does |
|---|---|
| `make build` | daemon for the host, web UI into `dist/web`, QAM panel into `plugin/dist` |
| `make daemon-linux` | static linux/amd64 daemon into `plugin/bin/dowserd`, built in Docker |
| `make test` | Rust tests, TypeScript checks, plugin unit tests |
| `make lint` | `cargo fmt --check`, `clippy -D warnings`, TypeScript checks |
| `make test-linux` | the `/proc` tests, in Docker |

## Docs

- `docs/dev/`: how the scanner works.
- `AGENTS.md`: rules for working on the code, for people and AI agents.

## License

MIT, see [LICENSE](LICENSE).
