#!/usr/bin/env bash
# Builds the library for arm64 phones with its Kotlin interface, and then the app.
#   ANDROID_HOME and JAVA_HOME (21) must be set. The NDK is the newest one there.
set -euo pipefail
cd "$(dirname "$0")/../.."; H=bindings/android/app/src/main
NDK=$(ls -d "${ANDROID_HOME:?}"/ndk/* | sort -V | tail -1)
N=$(ls -d "$NDK"/toolchains/llvm/prebuilt/*/bin); T=aarch64-linux-android
export CC_aarch64_linux_android=$N/${T}26-clang AR_aarch64_linux_android=$N/llvm-ar CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$N/${T}26-clang
# Phones with memory pages of 16 KB need this.
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384 -C strip=symbols"
cargo build --release -p mindoodb-ffi --lib --target $T
cargo build --release -p mindoodb-ffi
cargo run -q --release -p mindoodb-ffi --bin uniffi-bindgen -- generate --library target/release/libmindoodb_ffi.dylib --language kotlin --no-format --out-dir $H/java
mkdir -p $H/jniLibs/arm64-v8a; cp target/$T/release/libmindoodb_ffi.so $H/jniLibs/arm64-v8a/
cd bindings/android; ./gradlew -q assembleRelease
ls -l app/build/outputs/apk/release/*.apk app/src/main/jniLibs/*/*.so
