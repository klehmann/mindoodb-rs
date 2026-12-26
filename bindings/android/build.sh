#!/usr/bin/env bash
# Builds the Android library: MindooDB for phones and the emulator with its Kotlin interface, as a
# Maven repository in build/maven, and then the notes app that uses it.
#   ANDROID_HOME and JAVA_HOME (21) must be set. The NDK is the newest one there.
#   ./build.sh test   only the tests, which run on this computer
set -euo pipefail
cd "$(dirname "$0")/../.."; H=bindings/android/mindoodb/src/main
cargo build --release -p mindoodb-ffi
cargo run -q --release -p mindoodb-ffi --bin uniffi-bindgen -- generate --library target/release/libmindoodb_ffi.dylib --language kotlin --no-format --out-dir $H/java
if [ "${1:-}" = test ]; then cd bindings/android; exec ./gradlew -q :mindoodb:testReleaseUnitTest "${@:2}"; fi
NDK=$(ls -d "${ANDROID_HOME:?}"/ndk/* | sort -V | tail -1)
N=$(ls -d "$NDK"/toolchains/llvm/prebuilt/*/bin)
all="arm64-v8a=aarch64-linux-android x86_64=x86_64-linux-android armeabi-v7a=armv7-linux-androideabi"
for p in $all; do
  T=${p#*=}; low=${T//-/_}; up=$(tr a-z A-Z <<<"$low"); clang=$N/${T/armv7-/armv7a-}26-clang
  # Phones with memory pages of 16 KB need the alignment.
  export "CC_$low=$clang" "AR_$low=$N/llvm-ar" "CARGO_TARGET_${up}_LINKER=$clang" \
    "CARGO_TARGET_${up}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384 -C strip=symbols"
done
# All in one call, which compiles them side by side.
cargo build --release -p mindoodb-ffi --lib $(for p in $all; do echo --target "${p#*=}"; done)
for p in $all; do mkdir -p "$H/jniLibs/${p%%=*}"; cp "target/${p#*=}/release/libmindoodb_ffi.so" "$H/jniLibs/${p%%=*}/"; done
python3 sdks/no_paths.py $H/jniLibs/*/*.so
cd bindings/android; ./gradlew -q :mindoodb:publish assembleRelease
find ../../build/maven -name '*.aar' -exec ls -l {} +; ls -l app/build/outputs/apk/release/*.apk
