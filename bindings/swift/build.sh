#!/usr/bin/env bash
# Builds the Swift package: the library for iPhones, the simulator and Macs, and its Swift
# interface. Then `swift test` here, or add this directory to an app as a local package.
#   ./build.sh mac    only for this Mac, which is enough for `swift test`
set -euo pipefail
cd "$(dirname "$0")/../.."; H=bindings/swift; O=build/swift; N=mindoodb_ffiFFI
VERSION=$(sed -n "s/^VERSION = '\(.*\)'/\1/p" sdks/make.py)
FEATURES=${CRASH:+--features crash}   # CRASH=1 for trying what a crash report shows
export IPHONEOS_DEPLOYMENT_TARGET=17.0 MACOSX_DEPLOYMENT_TARGET=14.0
sets=("aarch64-apple-darwin x86_64-apple-darwin" "aarch64-apple-ios" "aarch64-apple-ios-sim x86_64-apple-ios")
[ "${1:-}" != mac ] || sets=(aarch64-apple-darwin)
rm -rf $O $H/MindooDBCore.xcframework; mkdir -p $O
. sdks/symbols.sh swift
# All in one call, which compiles them side by side.
cargo build --release -p mindoodb-ffi --lib $FEATURES $(printf -- '--target %s ' ${sets[*]})
(unset "${!CARGO_PROFILE_RELEASE_@}"; cargo run -q --release -p mindoodb-ffi --bin uniffi-bindgen -- generate --library target/aarch64-apple-darwin/release/libmindoodb_ffi.dylib --language swift --no-format --out-dir $O)
python3 sdks/panics.py $O/mindoodb_ffi.swift
cp $O/mindoodb_ffi.swift $H/Sources/MindooDB/Core.swift
# Dynamic frameworks: the static library has 250 MB for each processor, of which an app needs a tenth.
frameworks=()
for set in "${sets[@]}"; do
  F=$O/${set%% *}/$N.framework; id=@rpath/$N.framework/$N; at=$F; info=$F/Info.plist; minimum="MinimumOSVersion string 17.0"
  case $set in
    *darwin*) # On a Mac a framework has versions.
      at=$F/Versions/A; id=@rpath/$N.framework/Versions/A/$N; info=$at/Resources/Info.plist; minimum="LSMinimumSystemVersion string 14.0"
      mkdir -p $at/Resources; ln -s A $F/Versions/Current
      for part in $N Headers Modules Resources; do ln -s Versions/Current/$part $F/$part; done ;;
  esac
  mkdir -p $at/Headers $at/Modules
  parts=(); for t in $set; do parts+=("target/$t/release/libmindoodb_ffi.dylib"); done
  apple_symbols ${set%% *}/$N.framework "${parts[@]}"
  lipo -create "${parts[@]}" -output $at/$N
  strip -Sx $at/$N; install_name_tool -id $id $at/$N
  cp $O/$N.h $at/Headers/
  printf 'framework module %s {\n    header "%s.h"\n    export *\n}\n' $N $N > $at/Modules/module.modulemap
  for line in "CFBundleIdentifier string de.mindoo.mindoodb.core" "CFBundleName string $N" "CFBundleExecutable string $N" \
    "CFBundlePackageType string FMWK" "CFBundleInfoDictionaryVersion string 6.0" "CFBundleShortVersionString string $VERSION" \
    "CFBundleVersion string 1" "$minimum"; do /usr/libexec/PlistBuddy -c "Add :$line" $info > /dev/null; done
  python3 sdks/no_paths.py $at/$N; codesign --force --sign - $F
  frameworks+=(-framework $F)
done
xcodebuild -create-xcframework "${frameworks[@]}" -output $H/MindooDBCore.xcframework
