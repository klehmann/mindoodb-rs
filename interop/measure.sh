#!/usr/bin/env bash
# RAM of one server container during idle, pull and push of the fixture's docs.
#   measure.sh node-file|node-sqlite|rust <fixture.json> <full client store.db>
# Prints one JSON line. VmRSS = now, VmHWM = peak since the last reset,
# RssAnon = without file-backed pages such as the program itself (kB).
set -euo pipefail
cd "$(dirname "$0")/.."; K=$1; F=$2; FULL=$3; W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
LIMIT=${LIMIT:-1g}; NAME=mdbrs-m-$K
case $K in node-file) P=1911 V=mdbrs-nfile;; node-sqlite) P=1912 V=mdbrs-nsqlite;; rust) P=1913 V=mdbrs-rust;; esac
start() { # $1 = data volume
  docker rm -f $NAME >/dev/null 2>&1 || true
  local common=(-d --name $NAME --memory $LIMIT --memory-swap $LIMIT --cpus 4 -p 127.0.0.1:$P:1661 -v $1:/data)
  if [ $K = rust ]; then
    docker run "${common[@]}" -v mdbrs-target:/t:ro -v "$F":/trust.json:ro alpine:3 /t/release/mdb-server /trust.json /data 1661 0.0.0.0 >/dev/null
  else
    docker run "${common[@]}" -e MINDOO_LOG_LEVEL=error -e MINDOODB_SERVER_PASSWORD=server-pass -e MINDOODB_DEFAULT_STORE_TYPE=${K#node-} mdbrs-nodeserver >/dev/null
  fi
  for _ in $(seq 150); do curl -sf http://127.0.0.1:$P/health >/dev/null && return; sleep 0.1; done; docker logs $NAME | tail -5; exit 1
}
mem() { docker exec $NAME grep -E "$1" /proc/1/status | awk '{print $2}'; }
reset() { docker exec $NAME sh -c 'echo 5 > /proc/1/clear_refs'; }
B=target/release; export MDB_SERVER=http://127.0.0.1:$P
sed 's/"dbId": "main"/"dbId": "pushdb"/' "$F" > "$W/push.json"
sec() { node -p "JSON.parse(require('fs').readFileSync(0)).seconds"; }

start $V; sleep 8; idle=$(mem VmRSS); idleAnon=$(mem RssAnon)
reset; pull=$($B/mdb pull "$F" "$W/pull.db" | sec); pullPeak=$(mem VmHWM); sleep 8; after=$(mem VmRSS); afterAnon=$(mem RssAnon)
# Push into an empty database: a second db on Node, an empty volume for Rust.
if [ $K = rust ]; then docker volume rm mdbrs-rust-push >/dev/null 2>&1 || true; start mdbrs-rust-push; PF=$F; else PF=$W/push.json; docker rm -f $NAME >/dev/null
  docker run --rm -v $V:/data --entrypoint sh mdbrs-nodeserver -c 'rm -rf /data/bench-*/stores/pushdb'; start $V; sleep 3; fi
reset; push=$($B/mdb push "$PF" "$FULL" | tee "$W/push.out" | sec); pushPeak=$(mem VmHWM)
echo "{\"server\":\"$K\",\"limit\":\"$LIMIT\",\"idleKb\":$idle,\"idleAnonKb\":$idleAnon,\"pullPeakKb\":$pullPeak,\"afterPullKb\":$after,\"afterPullAnonKb\":$afterAnon,\"pullSec\":$pull,\"pushPeakKb\":$pushPeak,\"pushSec\":$push,\"push\":$(cat "$W/push.out")}"
docker rm -f $NAME >/dev/null
