#!/usr/bin/env bash
# All ways into a tenant, with what the packages for apps have, at a server that runs on its own.
#   [MINDOODB_DIR=<checkout with node_modules and dist>] joining.sh ts|rust COMMAND …
# The command finds the server in MINDOODB_SERVER_URL and the one who may create tenants there in
# MINDOODB_SERVER_USER, an identity file, and MINDOODB_SERVER_PASSWORD. For the core that is
#   joining.sh ts cargo test -p mdb-server --test app -- --ignored all_ways
set -euo pipefail
W=$(cd "$(dirname "$0")/.." && pwd)
kind=$1; shift
M=$(cd "${MINDOODB_DIR:?}" && pwd); T=$(mktemp -d)
MINDOODB_DIR=$M node "$W"/interop/init-server.cjs "$T/data" "$T/admin.json" > /dev/null
node -e 'const fs=require("fs"),[f,o]=process.argv.slice(1);fs.writeFileSync(o,JSON.stringify(JSON.parse(fs.readFileSync(f)).user))' "$T/admin.json" "$T/user.json"
port=$(node -e 'const s=require("net").createServer().listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close()})')
export MINDOODB_SERVER_PASSWORD=server-pass MINDOODB_CORS_ORIGIN='*'
relay=
# With RELAY=1 also over Iroh, with a relay of our own (`cargo build --release -p mdb-iroh --example relay`): the command
# finds it in MINDOODB_RELAY, and the server's ticket in MINDOODB_SERVER_TICKET. With RELAY=public over those of n0.
if [ "$kind" = rust ] && [ -n "${RELAY:-}" ]; then
  if [ "$RELAY" != public ]; then
    "$(dirname "${MDB_SERVER_BIN:-$W/target/release/mdb-server}")/examples/relay" > "$T/relay" 2>&1 &
    relay=$!
    until grep -q http "$T/relay"; do kill -0 "$relay" || { cat "$T/relay"; exit 1; }; sleep 0.1; done
    export MINDOODB_RELAY=$(cat "$T/relay") MINDOODB_IROH_RELAYS=$(cat "$T/relay")
  fi
  node -e 'const fs=require("fs"),f=process.argv[1],c=JSON.parse(fs.readFileSync(f));c.iroh={enabled:true};fs.writeFileSync(f,JSON.stringify(c))' "$T/data/config.json"
fi
case $kind in
  ts) node "$M/dist/node/server/server.js" -d "$T/data" -p "$port" > "$T/log" 2>&1 & ;;
  rust) "${MDB_SERVER_BIN:-$W/target/release/mdb-server}" "$T/data" "$port" > "$T/log" 2>&1 & ;;
  *) echo "ts or rust?"; exit 2 ;;
esac
pid=$!
disown
trap 'kill $pid $relay 2> /dev/null || true; [ -n "${KEEP:-}" ] && echo "kept $T" || rm -rf "${T:?}"' EXIT
export MINDOODB_SERVER_URL=http://127.0.0.1:$port MINDOODB_SERVER_USER=$T/user.json MINDOODB_SERVER_PASSWORD=sys-pass
for _ in $(seq 100); do curl -sf "$MINDOODB_SERVER_URL/health" > /dev/null && break; sleep 0.1; done
curl -sf "$MINDOODB_SERVER_URL/health" > /dev/null || { cat "$T/log"; exit 1; }
if [ "$kind" = rust ] && [ -n "${RELAY:-}" ]; then
  for _ in $(seq 300); do grep -q "ticket endpoint" "$T/log" && break; sleep 0.1; done
  export MINDOODB_SERVER_TICKET=$(sed -n 's/.*ticket \(endpoint[a-z0-9]*\).*/\1/p' "$T/log")
fi
"$@" || { code=$?; tail -30 "$T/log"; exit $code; }
