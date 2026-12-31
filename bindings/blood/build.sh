#!/usr/bin/env bash
# Builds the library for programs in Blood, from crates/blood, and puts it where tests/ and examples/cli look for it.
#   ./build.sh          for release, macOS on Apple silicon only: into library/PLATFORM, and once more into
#                       library/PLATFORM-debug, for crash reports. ../../sdks/make.py packs both
#   ./build.sh test     quicker, for this computer, also Linux
set -euo pipefail
cd "$(dirname "$0")/../.."; H=$PWD/bindings/blood; T=${CARGO_TARGET_DIR:-$PWD/target}
if [ "${1:-}" = test ]; then
  cargo build --lib -p mdb-c
  library=$H/library/test/libmdb_c.a; mkdir -p "${library%/*}"
  if [ "$(uname)" = Darwin ]; then
    # The strip of macOS breaks objects that were written in assembler.
    "$H/scripts/pack.sh" "$T/debug/libmdb_c.a" macos 15.0 "$library"
  else
    strip -S -o "$library" "$T/debug/libmdb_c.a"
  fi
else
  library=$H/library/macos-arm64/libmdb_c.a; mkdir -p "${library%/*}"
  cargo build --lib -p mdb-c --profile blood --target aarch64-apple-darwin
  "$H/scripts/pack.sh" "$T/aarch64-apple-darwin/blood/libmdb_c.a" macos 15.0 "$library" "$H/library/macos-arm64-debug"
fi
for at in tests examples/cli; do mkdir -p "$H/$at/mindoodb-lib"; cp "$library" "$H/$at/mindoodb-lib/"; done
ls -l "$library" | awk '{ print $5, $9 }'
