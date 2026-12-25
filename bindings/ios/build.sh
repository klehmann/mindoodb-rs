#!/usr/bin/env bash
# Builds the library for iPhones and the simulator, with its Swift interface. Then open
# Notes.xcodeproj, or build it for the simulator with `./build.sh app`.
set -euo pipefail
cd "$(dirname "$0")/../.."; H=bindings/ios; O=build/ios
export IPHONEOS_DEPLOYMENT_TARGET=17.0
for t in aarch64-apple-ios aarch64-apple-ios-sim; do cargo build --release -p mindoodb-ffi --lib --target $t; done
cargo build --release -p mindoodb-ffi
rm -rf $O $H/MindooDB.xcframework; mkdir -p $O/headers $H/Notes/Generated
cargo run -q --release -p mindoodb-ffi --bin uniffi-bindgen -- generate --library target/release/libmindoodb_ffi.dylib --language swift --no-format --out-dir $O
cp $O/mindoodb_ffiFFI.h $O/headers/; cp $O/mindoodb_ffiFFI.modulemap $O/headers/module.modulemap
cp $O/mindoodb_ffi.swift $H/Notes/Generated/
xcodebuild -create-xcframework \
  -library target/aarch64-apple-ios/release/libmindoodb_ffi.a -headers $O/headers \
  -library target/aarch64-apple-ios-sim/release/libmindoodb_ffi.a -headers $O/headers \
  -output $H/MindooDB.xcframework
if [ "${1:-}" = app ]; then
  xcodebuild -quiet -project $H/Notes.xcodeproj -scheme Notes -configuration Release -destination 'generic/platform=iOS Simulator' -derivedDataPath $O/xcode build
  ls -d $PWD/$O/xcode/Build/Products/*/Notes.app
fi
