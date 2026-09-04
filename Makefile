RUST_IMAGE := rust:1.100.1-alpine
LINUX_TARGET := x86_64-unknown-linux-musl

.PHONY: build daemon daemon-linux web plugin-ui test test-linux lint fmt clean

build: daemon web plugin-ui

daemon:
	cargo build --release

# Static linux/amd64 binary for the Deck, built in Docker so it works from macOS.
daemon-linux:
	docker run --rm --platform linux/amd64 \
		-v "$(CURDIR)":/src -w /src \
		-v dowser-cargo-registry:/usr/local/cargo/registry \
		-e CARGO_TARGET_DIR=/src/target/docker \
		$(RUST_IMAGE) sh -c 'apk add --no-cache musl-dev >/dev/null && cargo build --release --target $(LINUX_TARGET)'
	mkdir -p plugin/bin
	cp target/docker/$(LINUX_TARGET)/release/dowserd plugin/bin/dowserd

web:
	cd web && pnpm install --frozen-lockfile && pnpm build

plugin-ui:
	cd plugin && pnpm install --frozen-lockfile && pnpm build

test:
	cargo test
	cd web && pnpm typecheck
	cd plugin && pnpm typecheck

# Rust tests on Linux (native architecture), for the /proc code paths.
test-linux:
	docker run --rm \
		-v "$(CURDIR)":/src -w /src \
		-v dowser-cargo-registry:/usr/local/cargo/registry \
		-e CARGO_TARGET_DIR=/src/target/docker-native \
		$(RUST_IMAGE) sh -c 'apk add --no-cache musl-dev >/dev/null && cargo test'

lint:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings
	cd web && pnpm typecheck
	cd plugin && pnpm typecheck

fmt:
	cargo fmt

clean:
	cargo clean
	rm -rf dist plugin/dist plugin/bin
