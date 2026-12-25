#!/usr/bin/env bash
# All tests, the test programs side by side.
set -euo pipefail
cd "$(dirname "$0")"
cargo test -q -p mindoodb-core -p mdb-server --no-run
log=$(mktemp -d); trap 'rm -rf "$log"' EXIT
one() { cargo test -q -p "${@:2}" >"$log/$1" 2>&1 || { cat "$log/$1"; echo "FAILED: $1"; return 1; }; }
pids=(); one lib mindoodb-core --lib & pids+=($!); one doc mindoodb-core --doc & pids+=($!)
add() { for f in "$2"/tests/*.rs; do n=$(basename "$f" .rs); one "$1-$n" "$1" --test "$n" & pids+=($!); done; }
add mindoodb-core crates/core; add mdb-server crates/server
bad=0; for p in "${pids[@]}"; do wait "$p" || bad=1; done
cat "$log"/* | awk '/^test result/ { ok += $4; bad += $6; skip += $8 } END { print ok " passed, " bad " failed, " skip " ignored" }'
exit $bad
