#!/usr/bin/env bash
# Builds the Swift package: the library for iPhones, the simulator and Macs, and its Swift
# interface. Then `swift test` here, or add this directory to an app as a local package.
#   ./build.sh mac    only for this Mac, which is enough for `swift test`
set -euo pipefail
cd "$(dirname "$0")/../.."; H=bindings/swift; O=build/swift; L=libmindoodb_ffi.a
export IPHONEOS_DEPLOYMENT_TARGET=17.0 MACOSX_DEPLOYMENT_TARGET=14.0
sets=("aarch64-apple-darwin x86_64-apple-darwin" "aarch64-apple-ios" "aarch64-apple-ios-sim x86_64-apple-ios")
[ "${1:-}" != mac ] || sets=(aarch64-apple-darwin)
rm -rf $O $H/MindooDBCore.xcframework; mkdir -p $O/headers
# All in one call, which compiles them side by side.
cargo build --release -p mindoodb-ffi --lib $(printf -- '--target %s ' ${sets[*]})
libs=()
for set in "${sets[@]}"; do
  parts=()
  for t in $set; do parts+=("target/$t/release/$L"); done
  to=$O/${set%% *}; mkdir -p "$to"
  lipo -create "${parts[@]}" -output "$to/$L"
  libs+=(-library "$to/$L" -headers $O/headers)
done
cargo run -q --release -p mindoodb-ffi --bin uniffi-bindgen -- generate --library target/aarch64-apple-darwin/release/libmindoodb_ffi.dylib --language swift --no-format --out-dir $O
cp $O/mindoodb_ffiFFI.h $O/headers/; cp $O/mindoodb_ffiFFI.modulemap $O/headers/module.modulemap
cp $O/mindoodb_ffi.swift $H/Sources/MindooDB/Core.swift
xcodebuild -create-xcframework "${libs[@]}" -output $H/MindooDBCore.xcframework
