#!/usr/bin/env bash
# Builds the library for the JVM on computers and servers: the Kotlin interface of the Android library, with a native
# library per platform in the jar, where JNA finds it. As a Maven repository in build/maven-jvm.
#   ./build.sh [mac mac-intel linux linux-arm windows]   all of them if none is named
#   ./build.sh test                                      only the tests, with the library of this Mac
# JAVA_HOME must be set (17 or later). Linux needs Docker and gets a library for glibc 2.31 and later (Debian 11,
# Ubuntu 20.04, RHEL 9). Windows needs cargo-xwin.
set -euo pipefail
cd "$(dirname "$0")/../.."; W=$PWD; into=bindings/jvm/mindoodb/src/main/resources
put() { mkdir -p "$into/$2"; cp "$1" "$into/$2/"; python3 sdks/no_paths.py "$into/$2"/*; ls -l "$into/$2"/* | awk '{ print $5, $9 }'; }
linux() { # target, packages, folder
  mkdir -p "target/$3"
  docker run --rm --platform linux/arm64 -v "$W:/w:ro" -v mindoodb-jvm-linux:/out -v mindoodb-jvm-cargo:/usr/local/cargo/registry \
    -e CARGO_TARGET_DIR=/out -e CARGO_TERM_COLOR=never -w /src "rust:${RUST_VERSION:-1.97.1}-slim-bullseye" bash -ec "
      apt-get -qq update > /dev/null
      apt-get -qq install -y --no-install-recommends make $2 > /dev/null 2>&1
      cp -r /w/.cargo /w/Cargo.toml /w/Cargo.lock /w/crates .
      rustup -q target add $1 2> /dev/null
      export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc
      RUSTFLAGS='-C strip=symbols' cargo build -q --release --locked --target $1 -p mindoodb-ffi --lib >&2
      cat /out/$1/release/libmindoodb_ffi.so" > "target/$3/libmindoodb_ffi.so"
  put "target/$3/libmindoodb_ffi.so" "$3"
}
cargo build -q --release -p mindoodb-ffi
cargo run -q --release -p mindoodb-ffi --bin uniffi-bindgen -- generate --library target/release/libmindoodb_ffi.dylib --language kotlin \
  --no-format --out-dir bindings/android/mindoodb/src/main/java
python3 sdks/panics.py bindings/android/mindoodb/src/main/java/uniffi/mindoodb_ffi/mindoodb_ffi.kt
put target/release/libmindoodb_ffi.dylib darwin-aarch64
if [ "${1:-}" = test ]; then cd bindings/jvm; exec ./gradlew -q :mindoodb:test "${@:2}"; fi
[ $# -gt 0 ] || set -- mac mac-intel linux linux-arm windows
for p; do
  case $p in
    mac) ;;
    mac-intel)
      cargo build -q --release -p mindoodb-ffi --lib --target x86_64-apple-darwin
      put target/x86_64-apple-darwin/release/libmindoodb_ffi.dylib darwin-x86-64 ;;
    linux) linux x86_64-unknown-linux-gnu "gcc-x86-64-linux-gnu libc6-dev-amd64-cross" linux-x86-64 ;;
    linux-arm) linux aarch64-unknown-linux-gnu "gcc libc6-dev" linux-aarch64 ;;
    windows)
      cargo xwin build -q --release -p mindoodb-ffi --lib --target x86_64-pc-windows-msvc
      put target/x86_64-pc-windows-msvc/release/mindoodb_ffi.dll win32-x86-64 ;;
    *) echo "which platform is $p?"; exit 2 ;;
  esac
done
cd bindings/jvm; ./gradlew -q :mindoodb:publish
find ../../build/maven-jvm -name '*.jar' -exec ls -l {} +
