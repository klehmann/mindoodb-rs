#!/usr/bin/env bash
# The core for the client for Java and Kotlin: the bindings and a library per platform, where JNA finds it.
#   sdks/jvm.sh <checkout of the client> [mac mac-intel linux linux-arm windows]
# Without platforms only that of this Mac. Linux needs Docker and gets a library for glibc 2.31 and later
# (Debian 11, Ubuntu 20.04, RHEL 9). Windows needs cargo-xwin.
set -euo pipefail
client=$(cd "$1" && pwd); shift
cd "$(dirname "$0")/.."
into=$client/src/jvmMain
[ $# -gt 0 ] || set -- mac
put() { mkdir -p "$into/resources/$2"; cp "$1" "$into/resources/$2/"; python3 sdks/no_paths.py "$into/resources/$2"/*; ls -l "$into/resources/$2"/* | awk '{ print $5, $9 }'; }
linux() { # target, gcc, folder
  docker run --rm --platform linux/arm64 -v "$PWD:/w:ro" -v mindoodb-jvm-linux:/out -v mindoodb-jvm-cargo:/usr/local/cargo/registry \
    -e CARGO_TARGET_DIR=/out -e CARGO_TERM_COLOR=never -w /src "rust:${RUST_VERSION:-1.97.1}-slim-bullseye" bash -ec "
      apt-get -qq update > /dev/null
      apt-get -qq install -y --no-install-recommends make $2 > /dev/null 2>&1
      cp -r /w/.cargo /w/Cargo.toml /w/Cargo.lock /w/crates .
      rustup -q target add $1 2> /dev/null
      export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc
      cargo build -q --release --locked --target $1 -p mindoodb-jvm --lib >&2
      cat /out/$1/release/libmindoodb_jvm.so" > "target/$3.so"
  mkdir -p "target/$3"; mv "target/$3.so" "target/$3/libmindoodb_jvm.so"
  put "target/$3/libmindoodb_jvm.so" "$3"
}
licences() { # of what is in the libraries
  mkdir -p "$into/resources/META-INF/mindoodb"
  cp LICENSE "$into/resources/META-INF/mindoodb/"
  python3 sdks/notices.py mindoodb-jvm aarch64-apple-darwin x86_64-apple-darwin x86_64-pc-windows-msvc x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu \
    > "$into/resources/META-INF/mindoodb/THIRD-PARTY.txt"
}
for p; do
  case $p in
    mac)
      cargo build -q --release -p mindoodb-jvm
      cargo run -q --release -p mindoodb-jvm --bin uniffi-bindgen-jvm -- generate \
        --library target/release/libmindoodb_jvm.dylib --language kotlin --no-format --out-dir "$into/kotlin"
      put target/release/libmindoodb_jvm.dylib darwin-aarch64
      licences ;;
    mac-intel)
      cargo build -q --release -p mindoodb-jvm --lib --target x86_64-apple-darwin
      put target/x86_64-apple-darwin/release/libmindoodb_jvm.dylib darwin-x86-64 ;;
    linux) linux x86_64-unknown-linux-gnu "gcc-x86-64-linux-gnu libc6-dev-amd64-cross" linux-x86-64 ;;
    linux-arm) linux aarch64-unknown-linux-gnu "gcc libc6-dev" linux-aarch64 ;;
    windows)
      cargo xwin build -q --release -p mindoodb-jvm --lib --target x86_64-pc-windows-msvc
      put target/x86_64-pc-windows-msvc/release/mindoodb_jvm.dll win32-x86-64 ;;
    *) echo "which platform is $p?"; exit 2 ;;
  esac
done
