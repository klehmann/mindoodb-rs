#!/usr/bin/env bash
# Generates the Swift bindings and builds the probe for macOS.
set -euo pipefail
cd "$(dirname "$0")/../.."; O=build/swift; mkdir -p $O
cargo build --release -p mindoodb-ffi
cargo run -q --release -p mindoodb-ffi --bin uniffi-bindgen -- generate --library target/release/libmindoodb_ffi.dylib --language swift --language kotlin --no-format --out-dir $O
cp $O/mindoodb_ffiFFI.modulemap $O/module.modulemap
swiftc -O -swift-version 5 -I $O $O/mindoodb_ffi.swift bindings/swift/main.swift target/release/libmindoodb_ffi.a -o $O/swift-probe
ls -la $O $O/uniffi/*/* | grep -E 'probe|swift|kt'
