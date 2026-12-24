#!/usr/bin/env bash
# Peak RAM with N clients pulling everything at once: parallel.sh <kind> <fixture.json> <clients>
set -euo pipefail
cd "$(dirname "$0")/.."; K=$1; F=$2; N=$3; W=$(mktemp -d); NAME=mdbrs-p-$K; LIMIT=${LIMIT:-1g}
trap 'rm -rf "$W"; docker rm -f $NAME >/dev/null 2>&1' EXIT
case $K in node-file) P=1921 V=mdbrs-nfile;; node-sqlite) P=1922 V=mdbrs-nsqlite;; rust) P=1923 V=mdbrs-rust;; esac
C=(-d --name $NAME --memory $LIMIT --memory-swap $LIMIT --cpus 4 -p 127.0.0.1:$P:1661 -v $V:/data)
if [ $K = rust ]; then docker run "${C[@]}" -e MINDOODB_SERVER_PASSWORD=server-pass -v mdbrs-target:/t:ro alpine:3 /t/release/mdb-server /data 1661 0.0.0.0 >/dev/null
else docker run "${C[@]}" -e MINDOO_LOG_LEVEL=error -e MINDOODB_SERVER_PASSWORD=server-pass mdbrs-nodeserver >/dev/null; fi
for _ in $(seq 150); do curl -sf http://127.0.0.1:$P/health >/dev/null && break; sleep 0.1; done
t=$(date +%s); pids=(); ok=0
for i in $(seq $N); do MDB_SERVER=http://127.0.0.1:$P target/release/mdb pull "$F" "$W/$i.db" > "$W/$i.out" 2>&1 & pids+=($!); done
for p in "${pids[@]}"; do wait $p && ok=$((ok+1)) || true; done
hwm=$(docker exec $NAME grep VmHWM /proc/1/status | awk '{print $2}' || echo '"gone"')
echo "{\"server\":\"$K\",\"limit\":\"$LIMIT\",\"clients\":$N,\"ok\":$ok,\"peakKb\":$hwm,\"sec\":$(( $(date +%s)-t )),\"oom\":$(docker inspect -f '{{.State.OOMKilled}}' $NAME)}"
