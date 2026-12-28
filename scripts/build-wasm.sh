#!/bin/sh
# Builds the core as a WebAssembly module (a WASI reactor) into
# web/public/archimedes.wasm. See docs/wasm.md.
set -e
cd "$(dirname "$0")/.."
TARGET=wasm32-wasip1
if ! rustc --print target-libdir --target $TARGET >/dev/null 2>&1 || [ ! -d "$(rustc --print target-libdir --target $TARGET)" ]; then
    echo "error: Rust's $TARGET target isn't installed: rustup target add $TARGET" >&2
    exit 1
fi
CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_STRIP=symbols \
    cargo build --release --target $TARGET -p arc-wasm
mkdir -p web/public
cp target/$TARGET/release/archimedes.wasm web/public/
ls -l web/public/archimedes.wasm
