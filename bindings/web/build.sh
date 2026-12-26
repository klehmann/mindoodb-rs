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
cd bindings/web
rm -rf wasm dist
mkdir wasm
cp ../../build/web/mindoodb_wasm* wasm/
python3 ../../sdks/no_paths.py wasm/*.wasm
../react-native/node_modules/.bin/tsc -p .
cp -R wasm dist/web/wasm
ls -l wasm/*.wasm; gzip -9 -c wasm/*.wasm | wc -c
