#!/usr/bin/env bash
# Builds the package for React Native: the library for iOS and Android and its TypeScript interface.
# Then `npm test`, or add this directory to an app, see example/.
#   ./build.sh test      only for tests on this computer
#   ./build.sh ios|android   for one of them. Android needs ANDROID_HOME.
set -euo pipefail
cd "$(dirname "$0")/../.."; W=$PWD; H=$W/bindings/react-native; what=${1:-all}
[ -d "$H/node_modules" ] || (cd "$H" && npm ci)
# The first time this compiles the generator.
CARGO_TARGET_DIR=$W/target/ubrn cargo build -q --release --manifest-path "$H/node_modules/uniffi-bindgen-react-native/crates/ubrn_cli/Cargo.toml"
ubrn=$W/target/ubrn/release/uniffi-bindgen-react-native
cargo build --release -p mindoodb-rn --lib
case $(uname) in Darwin) L=libmindoodb_rn.dylib ;; *) L=libmindoodb_rn.so ;; esac
"$ubrn" generate jsi2 bindings --library --lib-name mindoodb_rn --no-format --ts-dir "$H/src/generated" "target/release/$L"
"$ubrn" generate napi bindings --library --lib-colocated --no-format --ts-dir "$H/src/node" "target/release/$L"
cp "target/release/$L" "$H/src/node/"
cd "$H"; npm run -s build
case $what in all | ios) "$ubrn" build jsi2 ios --release --config ubrn.config.yaml ;; esac
case $what in all | android) "$ubrn" build jsi2 android --release --config ubrn.config.yaml ;; esac
python3 "$W/sdks/no_paths.py" $(find ios android/src/main/jniLibs -name mindoodb_rn -type f -o -name '*.so' -o -name '*.a' 2>/dev/null)
