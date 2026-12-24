#!/usr/bin/env bash
# Round trips between the Rust and the TypeScript implementation:
#   check.sh <fixture.json> <workDir>   (the fixture's Node server must be running)
set -euo pipefail
F=$1; W=$2; R=http://127.0.0.1:${RUST_PORT:-1894}
cd "$(dirname "$0")/.."; B=target/release; export MINDOO_LOG_LEVEL=error
rm -rf "$W"; mkdir -p "$W"
N=$(node -p "require('$F').serverUrl"); ID=$(node -p "require('$F').samples[0].id")
ts() { node interop/ts-client.cjs "$F" "$1" 2>&1 | grep '^{'; }
echo "== Rust client -> Node server -> TS client (and an edit back)"
$B/mdb pull "$F" "$W/a.db"; $B/mdb verify "$F" "$W/a.db"
$B/mdb create "$F" "$W/a.db" 3; $B/mdb edit "$F" "$W/a.db" "$ID"; $B/mdb push "$F" "$W/a.db"
ts "$N"; $B/mdb pull "$F" "$W/a.db"
echo "== Rust client -> Rust server -> TS client (and an edit back)"
$B/mdb-server "$F" "$W/srv" "${RUST_PORT:-1894}" & P=$!; trap 'kill $P' EXIT
for _ in $(seq 50); do curl -sf "$R/health" >/dev/null && break; sleep 0.1; done
MDB_SERVER=$R $B/mdb push "$F" "$W/a.db"
ts "$R"; MDB_SERVER=$R $B/mdb pull "$F" "$W/b.db"
echo "== entry counts (a: before the last TS edit)"; for d in a b srv/docs/store; do sqlite3 "$W/$d.db" "select '$d', count(*), count(distinct doc_id) from entries"; done
