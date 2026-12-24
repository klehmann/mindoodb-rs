#!/usr/bin/env bash
# Generates the Dart bindings and builds the native library for macOS.
set -euo pipefail
cd "$(dirname "$0")"
dart pub get
"${FRB:-../../.data/tools/bin/flutter_rust_bridge_codegen}" generate
cargo build --release -p mindoodb_dart
dart analyze lib/src/rust/api.dart bin
