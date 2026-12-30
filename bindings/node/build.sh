#!/usr/bin/env bash
# Builds the package for Node.js: the TypeScript interface of ../react-native with a library per platform. ../react-native/build.sh
# must have run, with `test` at least.
# Then `node --import ./test/setup.js --test test/node.test.ts` in this directory.
#   ./build.sh [mac mac-intel linux linux-arm windows]   all of them if none is named. See sdks/computers.sh.
set -euo pipefail
cd "$(dirname "$0")/../.."; H=$PWD/bindings/node
. sdks/symbols.sh node
. sdks/computers.sh
put() {
  local at; case $2 in mac) at=darwin-arm64 ;; mac-intel) at=darwin-x64 ;; linux) at=linux-x64 ;; linux-arm) at=linux-arm64 ;; windows) at=win32-x64 ;; esac
  mkdir -p "$H/native/$at"; cp "$1" "$H/native/$at/"; computer_symbols "$2" "$at" "$H/native/$at/${1##*/}"; python3 sdks/no_paths.py "$H/native/$at"/*; ls -l "$H/native/$at"/* | awk '{ print $5, $9 }'
}
[ $# -gt 0 ] || set -- mac mac-intel linux linux-arm windows
rm -rf "${H:?}/dist"
[ -e "$H/node_modules" ] || ln -s ../react-native/node_modules "$H/node_modules"
(cd "$H" && ../react-native/node_modules/.bin/tsc -p .)
cp "$H/library.js" "$H/dist/node/"
python3 - "$H/dist" <<'E'
import re, sys
from pathlib import Path
# The generator writes for bundlers: Node.js wants the whole name of a file, and the library is not next to it.
for p in list(Path(sys.argv[1]).rglob('*.js')) + list(Path(sys.argv[1]).rglob('*.d.ts')):
    text = re.sub(r'''(from\s*['"]\.{1,2}/[^'"]*?mindoodb_rn(?:-ffi)?)(['"])''', r'\1.js\2', p.read_text())
    if p.name == 'mindoodb_rn-ffi.js':
        text, n = re.subn(r'resolveLibPath\(\{.*?\}\)', 'library()', text, flags=re.S)
        assert n == 1
        text = "import { library } from './library.js';\n" + text
    p.write_text(text)
E
computers mindoodb-rn put "$@"
