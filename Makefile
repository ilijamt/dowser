RUST_IMAGE := rust:1.100.1-alpine
LINUX_TARGET := x86_64-unknown-linux-musl

.PHONY: build daemon daemon-linux web plugin-ui plugin test test-linux e2e dev lint fmt clean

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

# Decky plugin zip: bin/dowserd (static linux/amd64), dist/index.js (QAM), dist/web (UI).
plugin: daemon-linux web plugin-ui
	rm -rf build/dowser && mkdir -p build/dowser/dist
	cp -R plugin/bin build/dowser/bin
	cp plugin/dist/index.js build/dowser/dist/
	cp -R dist/web build/dowser/dist/web
	cp plugin/main.py plugin/plugin.json plugin/package.json README.md LICENSE build/dowser/
	cd build && rm -f dowser.zip && zip -qr dowser.zip dowser
	@echo "build/dowser.zip"

test:
	cargo test
	cd web && pnpm typecheck
	cd plugin && pnpm typecheck
	cd plugin && python3 -m unittest discover -s tests

# Rust tests on Linux (native architecture), for the /proc code paths.
test-linux:
	docker run --rm \
		-v "$(CURDIR)":/src -w /src \
		-v dowser-cargo-registry:/usr/local/cargo/registry \
		-e CARGO_TARGET_DIR=/src/target/docker-native \
		$(RUST_IMAGE) sh -c 'apk add --no-cache musl-dev >/dev/null && cargo test'

# End-to-end test against a real process, in Docker (native architecture).
e2e:
	docker build -q -f e2e/Dockerfile -t dowser-e2e .
	docker run --rm --cap-add SYS_PTRACE dowser-e2e

# Daemon + UI + test target in Docker; open http://localhost:8787, password: dev-password-123
dev: web
	docker build -q -f e2e/Dockerfile -t dowser-e2e .
	-docker rm -f dowser-dev >/dev/null 2>&1
	docker run -d --name dowser-dev --cap-add SYS_PTRACE -p 127.0.0.1:8787:8787 \
		-e DOWSER_PASSWORD=dev-password-123 -v "$(CURDIR)/dist/web":/web:ro \
		-v "$(CURDIR)/e2e/dev.sh":/dev.sh:ro --entrypoint sh dowser-e2e /dev.sh
	@echo "open http://localhost:8787 (password: dev-password-123)"

lint:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings
	cd web && pnpm typecheck
	cd plugin && pnpm typecheck

fmt:
	cargo fmt

clean:
	cargo clean
	rm -rf dist build plugin/dist plugin/bin
