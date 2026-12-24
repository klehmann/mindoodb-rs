#!/usr/bin/env bash
# Builds the browser package into build/web (needs wasm-pack).
set -euo pipefail
cd "$(dirname "$0")/../.."
# macOS ar cannot index wasm objects; the Rust toolchain's llvm-ar can (component llvm-tools).
host=$(rustc -vV | sed -n 's/^host: //p')
export AR_wasm32_unknown_unknown="$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-ar"
wasm-pack build crates/wasm --release --target web --no-pack --out-dir ../../build/web
ls -l build/web/*.wasm; gzip -9 -c build/web/*.wasm | wc -c
