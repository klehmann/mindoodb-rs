#!/usr/bin/env bash
# (Re)starts the Node server container with 1 GB: node-container.sh <file|sqlite> <port>
docker rm -f mdbrs-n$1 >/dev/null 2>&1
docker run -d --name mdbrs-n$1 --memory 1g --memory-swap 1g --cpus 4 -p 127.0.0.1:$2:1661 -v mdbrs-n$1:/data \
  -e MINDOO_LOG_LEVEL=error -e MINDOODB_SERVER_PASSWORD=server-pass -e MINDOODB_DEFAULT_STORE_TYPE=$1 mdbrs-nodeserver >/dev/null
for _ in $(seq 100); do curl -sf http://127.0.0.1:$2/health >/dev/null && exit 0; sleep 0.1; done; docker logs mdbrs-n$1 | tail; exit 1
