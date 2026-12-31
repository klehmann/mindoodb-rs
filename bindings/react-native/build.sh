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
# Errors are of our own class, which apps can read, see src/mindooError.ts.
for f in "$H/src/generated/mindoodb_rn.ts" "$H/src/node/mindoodb_rn.ts"; do
  perl -0pi -e 's/case 1: return new MindooError\.Failed\(\{(reason: .*)\}\);/case 1: return failed({$1});/ or die "no MindooError"' "$f"
  cat >> "$f" << 'END'

import { MindooError as Ours } from '../mindooError.ts';
const failed = ({ reason, kindName: kind, wait: retryAfter, ...more }: MindooError['inner']): any =>
  new Ours(reason, { kind, retryAfter, ...more });
END
  # The stack that replaces the one of the error has only "Error" in front, and that is what Node.js and React Native print.
  perl -pi -e 's/__error\.stack = __stack;/__error.stack = __stack?.replace(\/^Error(?=\\n)\/, () => String(__error));/' "$f"
  grep -q 'String(__error)' "$f"
done
cp "target/release/$L" "$H/src/node/"
cd "$H"; npm run -s build
if [ "$what" = test ]; then exit; fi
cd "$W"; . sdks/symbols.sh react-native; cd "$H"
NDK=$(ls -d "${ANDROID_HOME:-none}"/ndk/* 2> /dev/null | sort -V | tail -1); B=$(ls -d "$NDK"/toolchains/llvm/prebuilt/*/bin 2> /dev/null || true)
case $what in all | ios) "$ubrn" build jsi2 ios --release --config ubrn.config.yaml ;; esac
case $what in all | android) "$ubrn" build jsi2 android --release --config ubrn.config.yaml ;; esac
cd "$W"
case $what in all | ios)
  for F in "$H"/ios/mindoodb_rn.xcframework/*/mindoodb_rn.framework; do
    at=${F%/*}; apple_symbols "${at##*/}/mindoodb_rn.framework" "$F/mindoodb_rn"
    strip -Sx "$F/mindoodb_rn"; python3 sdks/no_paths.py "$F/mindoodb_rn"; codesign --force --sign - "$F"
  done ;;
esac
case $what in all | android)
  for l in "$H"/android/src/main/jniLibs/*/libmindoodb_rn.so; do at=${l%/*}; android_symbols "$B" "${at##*/}" "$l"; done ;;
esac
