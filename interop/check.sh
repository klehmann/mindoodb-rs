#!/usr/bin/env bash
# Round trips between the Rust and the TypeScript implementation, on one server
# data directory: Node server, Rust server, Node server again; then a tenant founded on the Rust server.
#   check.sh [docs]        with PLAYWRIGHT_DIR also the browser probe (build it first)
set -euo pipefail
cd "$(dirname "$0")/.."; B=target/release; W=$(mktemp -d); P=
export MINDOO_LOG_LEVEL=error MINDOODB_SERVER_PASSWORD=server-pass
stop() { [ -z "$P" ] || { kill "$P"; wait "$P" 2>/dev/null || true; P=; }; }
trap 'stop; rm -rf "${W:?}"' EXIT
NODE_PORT=${NODE_PORT:-1891} RUST_PORT=${RUST_PORT:-1894}
N=http://127.0.0.1:$NODE_PORT R=http://127.0.0.1:$RUST_PORT F=$W/fix.json
up() { for _ in $(seq 100); do curl -sf "$1/health" >/dev/null && return; sleep 0.1; done; tail -5 "$W/server.log"; exit 1; }
node_server() { node "${MINDOODB_DIR:-../mindoodb}/dist/node/server/server.js" -d "$W/data" -p "$NODE_PORT" >"$W/server.log" 2>&1 & P=$!; up "$N"; }
rust_server() { $B/mdb-server "$W/data" "$RUST_PORT" >"$W/server.log" 2>&1 & P=$!; up "$R"; }
ts() { node interop/ts-client.cjs "$F" "$1" 2>&1 | grep '^{' || { echo "TypeScript client failed"; tail -5 "$W/server.log"; exit 1; }; }
rust() { MDB_SERVER=$1 $B/mdb "$2" "$F" "$W/$3.db" "${@:4}"; }

node interop/init-server.cjs "$W/data" "$W/admin.json"
node_server; node interop/seed.cjs "$N" "$W/admin.json" "$F" "${1:-100}" 3
ID=$(node -p "require('$F').samples[0].id")
echo "== Rust client -> Node server -> TS client (and an edit back)"
rust "$N" pull a; rust "$N" verify a; rust "$N" create a 3; rust "$N" edit a "$ID"; rust "$N" push a; rust "$N" files a; ts "$N"; rust "$N" pull a; rust "$N" files a
# The edited document is no longer as it was seeded.
node -e "const fs=require('fs'),f=require('$F');f.samples.shift();fs.writeFileSync('$F',JSON.stringify(f))"
rust "$N" fetch f; rust "$N" verify f
stop; echo "== the same with the Rust server on the Node server's data"
rust_server; rust "$R" pull b; rust "$R" verify b; rust "$R" create b 3; rust "$R" push b; rust "$R" files b; ts "$R"; rust "$R" pull b; rust "$R" fetch f
if [ -n "${PLAYWRIGHT_DIR:-}" ]; then
  sed "s#\"serverUrl\": *\"[^\"]*\"#\"serverUrl\":\"$R\"#" "$F" >"$W/web.json"
  for browser in chromium webkit; do echo "== $browser with the Rust server"; node bindings/web/probe.cjs "$W/web.json" $browser "From $browser"; done
fi
stop; echo "== and the Node server again"
node_server; ts "$N"; rust "$N" pull c; rust "$N" verify c; rust "$N" files c
stop; echo "== a tenant founded on the Rust server, then read from the Node server"
rust_server; F=$W/fix2.json; node interop/seed.cjs "$R" "$W/admin.json" "$F" 20 2; node interop/admin.cjs "$R" "$W/admin.json" "$F"
rust "$R" pull d; rust "$R" verify d; rust "$R" files d; ts "$R"
stop; node_server; ts "$N"; rust "$N" pull e; rust "$N" verify e; node interop/admin.cjs "$N" "$W/admin.json" "$F"
stop; echo "== entry counts (a: before the Rust server, f: as b, with a key that only fetches)"
for d in a b c d e f; do sqlite3 "$W/$d.db" "select '$d', count(*), count(distinct doc_id) from entries"; done
