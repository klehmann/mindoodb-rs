#!/bin/sh
# Folds a library into one object that only shows the functions of mdb-c.
#   pack.sh IN.a LD_PLATFORM MIN_VERSION OUT.a [DEBUG], as in: pack.sh target/aarch64-apple-darwin/blood/libmdb_c.a macos 15.0 libmdb_c.a
# DEBUG is a directory for the same library once more, with what `dsymutil` needs to turn the addresses in a crash report into files and
# lines: libmdb_c.a names the objects it was made of, and objects.a has them. Only of use if it was built with line numbers.
set -e
here=$(cd "$(dirname "$0")" && pwd)
work=$(cd "$(mktemp -d)" && pwd -P); trap 'rm -rf "$work"' EXIT
for f in call take start next abi; do echo "_mdb_$f"; done > "$work/exports"
# The place of the objects from the folder of a program, where get-library.sh puts them.
mkdir "$work/mindoodb-lib"
cp -c "$1" "$work/mindoodb-lib/objects.a"
# Error messages name source files, and so the home directory of whoever built it.
python3 "$here/../../../sdks/no_paths.py" "$work/mindoodb-lib/objects.a"
(cd "$work" && ld -r -arch arm64 -platform_version "$2" "$3" "$3" -oso_prefix "$work/" -exported_symbols_list exports \
  $(sed 's/^/-u /' exports) mindoodb-lib/objects.a -o mdb.o 2> log) || { cat "$work/log"; exit 1; }
if [ -n "${5:-}" ]; then
  rm -rf "$5"; mkdir -p "$5"
  ar rcs "$5/libmdb_c.a" "$work/mdb.o"
  nm -ap "$work/mdb.o" | sed -n 's/.* OSO .*(\(.*\))$/\1/p' > "$work/used"
  python3 "$here/objects.py" "$work/mindoodb-lib/objects.a" "$work/used" "$5/objects.a"
fi
strip -S -x "$work/mdb.o"
rm -f "$4"
ar rcs "$4" "$work/mdb.o"
