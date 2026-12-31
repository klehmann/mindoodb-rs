#!/usr/bin/env bash
# Builds the Flutter package: the Dart interface and the libraries in native/, which
# hook/build.dart puts into apps. Needs flutter_rust_bridge_codegen 2.13.0, and ANDROID_HOME.
#   ./build.sh mac    only for this Mac, which is enough for `dart test`
set -euo pipefail
cd "$(dirname "$0")"; ROOT=$(cd ../.. && pwd)
dart pub get
"${FRB:-$ROOT/.data/tools/bin/flutter_rust_bridge_codegen}" generate
# It takes for granted that errors in streams are of anyhow. Ours have a kind.
g=lib/src/rust/frb_generated.dart; grep -q 'decodeErrorData: sse_decode_AnyhowException' $g
sed -i.bak 's/decodeErrorData: sse_decode_AnyhowException/decodeErrorData: sse_decode_mindoo_exception/' $g; rm $g.bak
cd "$ROOT"; N=bindings/dart/native
L=libmindoodb_dart; export MACOSX_DEPLOYMENT_TARGET=14.0 IPHONEOS_DEPLOYMENT_TARGET=17.0
. sdks/symbols.sh flutter
all="macos_arm64=aarch64-apple-darwin"
if [ "${1:-}" != mac ]; then
  all+=" macos_x64=x86_64-apple-darwin ios_arm64=aarch64-apple-ios ios_simulator_arm64=aarch64-apple-ios-sim ios_simulator_x64=x86_64-apple-ios"
  all+=" android_arm64=aarch64-linux-android android_x64=x86_64-linux-android android_arm=armv7-linux-androideabi"
  NDK=$(ls -d "${ANDROID_HOME:?}"/ndk/* | sort -V | tail -1); B=$(ls -d "$NDK"/toolchains/llvm/prebuilt/*/bin)
  for T in aarch64-linux-android x86_64-linux-android armv7-linux-androideabi; do
    low=${T//-/_}; up=$(tr a-z A-Z <<<"$low"); clang=$B/${T/armv7-/armv7a-}26-clang
    # Phones with memory pages of 16 KB need the alignment.
    export "CC_$low=$clang" "AR_$low=$B/llvm-ar" "CARGO_TARGET_${up}_LINKER=$clang" \
      "CARGO_TARGET_${up}_RUSTFLAGS=$ANDROID_FLAGS"
  done
fi
# All in one call, which compiles them side by side.
cargo build --release -p mindoodb_dart --lib $(for p in $all; do echo --target "${p#*=}"; done)
for p in $all; do
  case $p in android*) file=$L.so ;; *) file=$L.dylib ;; esac
  mkdir -p "$N/${p%%=*}"; cp "target/${p#*=}/release/$file" "$N/${p%%=*}/"
  case $p in
    android_arm64=*) android_symbols "$B" arm64-v8a "$N/${p%%=*}/$file" ;;
    android_arm=*) android_symbols "$B" armeabi-v7a "$N/${p%%=*}/$file" ;;
    android_x64=*) android_symbols "$B" x86_64 "$N/${p%%=*}/$file" ;;
    *) apple_symbols "${p%%=*}/$L" "target/${p#*=}/release/$file"; strip -Sx "$N/${p%%=*}/$file" ;;
  esac
done
python3 sdks/no_paths.py $N/*/*
ls -l $N/*
