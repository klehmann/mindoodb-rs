#!/usr/bin/env bash
# Builds the Android library: MindooDB for phones and the emulator with its Kotlin interface, as a
# Maven repository in build/maven, and then the notes app that uses it.
#   ANDROID_HOME and JAVA_HOME (21) must be set. The NDK is the newest one there.
#   ./build.sh test   only the tests, which run on this computer
set -euo pipefail
cd "$(dirname "$0")/../.."; H=bindings/android/mindoodb/src/main
cargo build --release -p mindoodb-ffi
cargo run -q --release -p mindoodb-ffi --bin uniffi-bindgen -- generate --library target/release/libmindoodb_ffi.dylib --language kotlin --no-format --out-dir $H/java
if [ "${1:-}" = test ]; then cd bindings/android; exec ./gradlew -q :mindoodb:testReleaseUnitTest; fi
NDK=$(ls -d "${ANDROID_HOME:?}"/ndk/* | sort -V | tail -1)
N=$(ls -d "$NDK"/toolchains/llvm/prebuilt/*/bin)
for pair in arm64-v8a:aarch64-linux-android:aarch64-linux-android x86_64:x86_64-linux-android:x86_64-linux-android armeabi-v7a:armv7-linux-androideabi:armv7a-linux-androideabi; do
  IFS=: read -r abi T clang <<<"$pair"; low=${T//-/_}; up=$(tr a-z A-Z <<<"$low")
  # Phones with memory pages of 16 KB need the alignment.
  env "CC_$low=$N/${clang}26-clang" "AR_$low=$N/llvm-ar" "CARGO_TARGET_${up}_LINKER=$N/${clang}26-clang" \
    "CARGO_TARGET_${up}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384 -C strip=symbols" \
    cargo build --release -p mindoodb-ffi --lib --target "$T"
  mkdir -p "$H/jniLibs/$abi"; cp "target/$T/release/libmindoodb_ffi.so" "$H/jniLibs/$abi/"
done
cd bindings/android; ./gradlew -q :mindoodb:publish assembleRelease
find ../../build/maven -name '*.aar' -exec ls -l {} +; ls -l app/build/outputs/apk/release/*.apk
