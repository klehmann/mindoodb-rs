#!/usr/bin/env bash
# Builds the npm package for browsers (needs wasm-pack, and `npm install` in ../react-native). With
# `checks` it also builds what check.cjs needs, into build/web.
set -euo pipefail
cd "$(dirname "$0")/../.."
# macOS ar cannot index wasm objects; the Rust toolchain's llvm-ar can (component llvm-tools).
host=$(rustc -vV | sed -n 's/^host: //p')
export AR_wasm32_unknown_unknown="$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-ar"
# Checking signatures is a third quicker with it. All browsers that have the file access needed here know it.
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="-C target-feature=+simd128"
wasm-pack build crates/wasm --release --target web --no-pack --out-dir ../../build/web
# Only loaded for direct connections. Small rather than fast: the network is slower than it anyway.
CARGO_PROFILE_RELEASE_OPT_LEVEL=s wasm-pack build crates/iroh-web --release --target web --no-pack --out-dir ../../build/iroh-web
cd bindings/web
rm -rf wasm dist
mkdir wasm
cp ../../build/web/mindoodb_wasm* wasm/
mkdir wasm/iroh
cp ../../build/iroh-web/mindoodb_iroh_web* wasm/iroh/
python3 ../../sdks/no_paths.py wasm/*.wasm wasm/iroh/*.wasm
../react-native/node_modules/.bin/tsc -p .
cp -R wasm dist/web/wasm
for f in wasm/*.wasm wasm/iroh/*.wasm; do echo "$f: $(wc -c < $f) bytes, $(gzip -9 -c $f | wc -c) packed"; done
