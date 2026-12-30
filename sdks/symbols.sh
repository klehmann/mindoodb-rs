# For the build.sh of the bindings: keeps what turns the addresses in a crash report into functions, files and lines, and leaves it
# out of the libraries. It goes to build/symbols/SDK, and with sdks/push.sh into the release on GitHub.
#   . sdks/symbols.sh SDK          then everything that is built has it
export CARGO_PROFILE_RELEASE_DEBUG=line-tables-only CARGO_PROFILE_RELEASE_STRIP=none
SYMBOLS=$PWD/build/symbols/${1:?}; rm -rf "${SYMBOLS:?}"; mkdir -p "$SYMBOLS"
# With it a report says which of all builds it is about.
ANDROID_FLAGS="-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,--build-id=sha1"

# apple_symbols NAME LIBRARY…    of one library, for each processor it is for. Before `strip`.
apple_symbols() {
  local at=$SYMBOLS/$1.dSYM name=${1##*/}; name=${name%%.*}; local parts=() l; shift
  for l; do dsymutil --flat "$l" -o "$l.dwarf" 2> "$l.log" || { cat "$l.log"; return 1; }; parts+=("$l.dwarf"); done
  mkdir -p "$at/Contents/Resources/DWARF"
  lipo -create "${parts[@]}" -output "$at/Contents/Resources/DWARF/$name"
  printf '%s\n' '<?xml version="1.0" encoding="UTF-8"?>' '<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>com.apple.xcode.dsym.de.mindoo.'"$name"'</string><key>CFBundlePackageType</key><string>dSYM</string><key>CFBundleInfoDictionaryVersion</key><string>6.0</string></dict></plist>' > "$at/Contents/Info.plist"
  rm "${parts[@]}" "${parts[@]/%.dwarf/.log}"
  python3 sdks/no_paths.py "$at/Contents/Resources/DWARF/$name"
}
# elf_symbols BIN DIR LIBRARY    the library is without them afterwards. BIN has the tools of LLVM.
elf_symbols() {
  mkdir -p "$SYMBOLS/$2"
  python3 sdks/no_paths.py "$3"
  "$1/llvm-readelf" -n "$3" | grep -q 'Build ID' || { echo "$3 has no build id"; return 1; }
  "$1/llvm-objcopy" --only-keep-debug --compress-debug-sections=zlib "$3" "$SYMBOLS/$2/${3##*/}"
  "$1/llvm-strip" --strip-all "$3"
}
# android_symbols BIN ABI LIBRARY    BIN is that of the NDK.
android_symbols() { elf_symbols "$1" "android/$2" "$3"; }
# computer_symbols PLATFORM DIR LIBRARY    for macOS, Linux and Windows, the platforms of computers.sh. DIR is that of the package, and
# LIBRARY is the one in the package, which is without them afterwards. For macOS it keeps the names of its functions: programs there are
# no apps to be small, and a report has at least these then.
computer_symbols() {
  local name=${3##*/} ndk
  case $1 in
    mac*) apple_symbols "macos/$2/$name" "$3"; strip -S "$3" ;;
    linux*)
      ndk=$(ls -d "${ANDROID_HOME:-$HOME/Library/Android/sdk}"/ndk/*/toolchains/llvm/prebuilt/*/bin | sort -V | tail -1)
      elf_symbols "$ndk" "linux/$2" "$3" ;;
    windows) mkdir -p "$SYMBOLS/windows/$2"; cp "target/x86_64-pc-windows-msvc/release/${name%.dll}.pdb" "$SYMBOLS/windows/$2/"; python3 sdks/no_paths.py "$SYMBOLS/windows/$2"/* ;;
  esac
}
