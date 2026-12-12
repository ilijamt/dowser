# Keep in step with backend/Dockerfile.
RUST_IMAGE := rust:1.100.1-alpine
LINUX_TARGET := x86_64-unknown-linux-musl

# $(call docker-cargo,<platform flag>,<target dir>,<cargo args>)
define docker-cargo
docker run --rm $(1) \
		-v "$(CURDIR)":/src -w /src \
		-v dowser-cargo-registry:/usr/local/cargo/registry \
		-e CARGO_TARGET_DIR=/src/target/$(2) \
		$(RUST_IMAGE) sh -c 'apk add --no-cache musl-dev >/dev/null && cargo $(3)'
endef

.PHONY: typecheck build daemon daemon-linux web plugin-ui plugin test test-linux e2e e2e-image dev deck-dev deck-targets lint fmt docs clean

DECK ?= deck@steamdeck.local
DECK_DEV_PORT ?= 8788

build: daemon plugin-ui

daemon:
	cargo build --release

# Static linux/amd64 binary for the Deck into bin/dowserd, built the way the Decky CLI builds it.
daemon-linux:
	docker build -q --platform linux/amd64 -t dowser-backend backend >/dev/null
	mkdir -p bin
	docker run --rm --platform linux/amd64 -v "$(CURDIR)":/plugin -v "$(CURDIR)/backend":/backend \
		-v "$(CURDIR)/bin":/backend/out -v dowser-cargo-registry:/usr/local/cargo/registry dowser-backend

web:
	cd web && pnpm install --frozen-lockfile && pnpm build

# QAM panel into dist/index.js and web UI into dist/web, as the Decky CLI builds them.
plugin-ui:
	pnpm install --frozen-lockfile && pnpm build

# Decky plugin zip: bin/dowserd (static linux/amd64), dist/index.js (QAM), dist/web (UI).
plugin: daemon-linux plugin-ui
	rm -rf build/dowser && mkdir -p build/dowser
	cp -R bin dist main.py plugin.json package.json README.md LICENSE build/dowser/
	cd build && rm -f dowser.zip && zip -qr dowser.zip dowser
	@echo "build/dowser.zip"

typecheck:
	cd web && pnpm typecheck
	pnpm typecheck

test: typecheck
	python3 -I scripts/check-agents-md.py
	cargo test
	cargo test --no-default-features
	# The plugin's tests run this build's `dowserd settings`.
	cargo build
	python3 -m unittest discover -s plugin/tests

# Rewrites the generated docs (docs/mcp-tools.json, docs/openapi.json); `make test` fails while they are out
# of date.
docs:
	DOWSER_BLESS=1 cargo test --lib -- mcp::doc api::openapi

# Rust tests on Linux (native architecture), for the /proc code paths.
test-linux:
	$(call docker-cargo,,docker-native,test)

# End-to-end test against a real process, in Docker (native architecture).
e2e-image:
	docker build -q --build-arg RUST_IMAGE=$(RUST_IMAGE) -f e2e/Dockerfile -t dowser-e2e .

e2e: e2e-image
	docker run --rm --cap-add SYS_PTRACE dowser-e2e

# Daemon + UI + test target in Docker; open http://localhost:8787, password: dev-password-123
dev: web e2e-image
	-docker rm -f dowser-dev >/dev/null 2>&1
	docker run -d --name dowser-dev --cap-add SYS_PTRACE -p 127.0.0.1:8787:8787 \
		-e DOWSER_PASSWORD=dev-password-123 -v "$(CURDIR)/dist/web":/web:ro \
		-v "$(CURDIR)/e2e/dev.sh":/dev.sh:ro --entrypoint sh dowser-e2e /dev.sh
	@echo "open http://localhost:8787 (password: dev-password-123)"

# Development: this build's daemon on the Deck as root, started with sudo (asks for the
# Deck's sudo password), without reinstalling the plugin. Runs until Ctrl+C, without a
# password on port $(DECK_DEV_PORT), with the installed plugin's UI. Detach the plugin's
# dowserd from the game first: only one tracer can attach.
deck-dev: daemon-linux
	scp bin/dowserd $(DECK):/tmp/dowserd-dev
	ssh -t $(DECK) 'sudo /tmp/dowserd-dev --listen 0.0.0.0:$(DECK_DEV_PORT) --no-auth \
		--web $$HOME/homebrew/plugins/dowser/dist/web --data /tmp/dowserd-dev-data; \
		rm -f /tmp/dowserd-dev'

# Test programs for checking code injection on the Deck (e2e/README.md): the e2e
# target and the Wine-like one, static linux/amd64, copied to /tmp on the Deck.
deck-targets:
	$(call docker-cargo,--platform linux/amd64,docker,build --release --target $(LINUX_TARGET) --example target --example winelike)
	scp target/docker/$(LINUX_TARGET)/release/examples/target \
		target/docker/$(LINUX_TARGET)/release/examples/winelike $(DECK):/tmp/

lint:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings
	cargo clippy --all-targets --features fake -- -D warnings
	cargo clippy --all-targets --no-default-features -- -D warnings
	cargo clippy --all-targets --no-default-features --features fake -- -D warnings
	cargo clippy --all-targets --no-default-features --features mcp,repo -- -D warnings
	$(MAKE) typecheck

fmt:
	cargo fmt

clean:
	cargo clean
	rm -rf dist build bin
