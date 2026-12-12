#!/bin/sh
# Static linux/amd64 dowserd and its crates' licences into /backend/out, which the Decky CLI
# packs as bin/.
set -eu

target=x86_64-unknown-linux-musl
export CARGO_TARGET_DIR=/plugin/target/docker

cd /plugin
cargo build --release --locked --target "$target"
cp "$CARGO_TARGET_DIR/$target/release/dowserd" /backend/out/dowserd
cargo about generate --locked -c backend/about.toml -o /backend/out/THIRD_PARTY_LICENSES backend/about.hbs
