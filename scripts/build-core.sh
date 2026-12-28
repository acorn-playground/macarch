#!/bin/sh
# Builds the Rust core as build/lib/libarc.a, which the Swift packages link.
#   scripts/build-core.sh              this computer's architecture
#   PROFILE=quick scripts/build-core.sh  the same, in seconds, and a little slower to run
#   UNIVERSAL=1 scripts/build-core.sh  Apple silicon and Intel
set -e
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=26.0
mkdir -p build/lib
TARGET_DIR=${CARGO_TARGET_DIR:-target}
if [ -n "$UNIVERSAL" ]; then
    for t in aarch64-apple-darwin x86_64-apple-darwin; do cargo build --release --target $t -p arc-ffi; done
    lipo -create "$TARGET_DIR"/aarch64-apple-darwin/release/libarc.a "$TARGET_DIR"/x86_64-apple-darwin/release/libarc.a -output build/lib/libarc.new
else
    PROFILE=${PROFILE:-release}
    cargo build --profile "$PROFILE" -p arc-ffi
    cp "$TARGET_DIR/$PROFILE/libarc.a" build/lib/libarc.new
fi
# SwiftPM doesn't notice when a library it links changes, so make it link again.
if cmp -s build/lib/libarc.new build/lib/libarc.a; then
    rm build/lib/libarc.new
else
    mv build/lib/libarc.new build/lib/libarc.a
    for p in . Packages/ArchimedesCore; do
        for b in "$p"/.build/debug "$p"/.build/release "$p"/.build/out/Products/*; do
            for f in macarch-cli macarch-mcp MacArch linuxarch; do rm -f "$b/$f"; done
            rm -rf "$b"/*.xctest
        done
    done
fi
