#!/usr/bin/env bash
# All core tests, the test programs side by side.
set -euo pipefail
cd "$(dirname "$0")"
cargo test -q -p mindoodb-core --no-run
log=$(mktemp -d); trap 'rm -rf "$log"' EXIT
one() { cargo test -q -p mindoodb-core "${@:2}" >"$log/$1" 2>&1 || { cat "$log/$1"; echo "FAILED: $1"; return 1; }; }
pids=(); one lib --lib & pids+=($!)
for f in crates/core/tests/*.rs; do n=$(basename "$f" .rs); one "$n" --test "$n" & pids+=($!); done
bad=0; for p in "${pids[@]}"; do wait "$p" || bad=1; done
cat "$log"/* | awk '/^test result/ { ok += $4; bad += $6; skip += $8 } END { print ok " passed, " bad " failed, " skip " ignored" }'
exit $bad
