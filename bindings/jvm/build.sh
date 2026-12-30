#!/usr/bin/env bash
# Builds the library for the JVM on computers and servers: the Kotlin interface of the Android library, with a native
# library per platform in the jar, where JNA finds it. As a Maven repository in build/maven-jvm.
#   ./build.sh [mac mac-intel linux linux-arm windows]   all of them if none is named
#   ./build.sh test                                      only the tests, with the library of this Mac
# JAVA_HOME must be set (17 or later). Linux needs Docker and gets a library for glibc 2.31 and later (Debian 11,
# Ubuntu 20.04, RHEL 9). Windows needs cargo-xwin.
set -euo pipefail
cd "$(dirname "$0")/../.."; into=bindings/jvm/mindoodb/src/main/resources
[ "${1:-}" = test ] || . sdks/symbols.sh jvm
. sdks/computers.sh
put() { # where JNA looks
  local at; case $2 in mac) at=darwin-aarch64 ;; mac-intel) at=darwin-x86-64 ;; linux) at=linux-x86-64 ;; linux-arm) at=linux-aarch64 ;; windows) at=win32-x86-64 ;; esac
  mkdir -p "$into/$at"; cp "$1" "$into/$at/"; [ -z "${SYMBOLS:-}" ] || computer_symbols "$2" "$at" "$into/$at/${1##*/}"; python3 sdks/no_paths.py "$into/$at"/*; ls -l "$into/$at"/* | awk '{ print $5, $9 }'
}
cargo build -q --release -p mindoodb-ffi
cargo run -q --release -p mindoodb-ffi --bin uniffi-bindgen -- generate --library target/release/libmindoodb_ffi.dylib --language kotlin \
  --no-format --out-dir bindings/android/mindoodb/src/main/java
python3 sdks/panics.py bindings/android/mindoodb/src/main/java/uniffi/mindoodb_ffi/mindoodb_ffi.kt
put target/release/libmindoodb_ffi.dylib mac
if [ "${1:-}" = test ]; then cd bindings/jvm; exec ./gradlew -q :mindoodb:test "${@:2}"; fi
[ $# -gt 0 ] || set -- mac mac-intel linux linux-arm windows
computers mindoodb-ffi put "$@"
cd bindings/jvm; ./gradlew -q :mindoodb:publish
find ../../build/maven-jvm -name '*.jar' -exec ls -l {} +
