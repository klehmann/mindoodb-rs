#!/usr/bin/env bash
# Lets a TypeScript server and the Rust server sync with each other, with DIRECT=1 over Iroh.
#   MINDOODB_DIR=<checkout with node_modules> peers.sh [server binary]
set -euo pipefail
cd "$(dirname "$0")/.."
export MDB_SERVER_BIN=$PWD/${1:-target/release/mdb-server} MINDOO_LOG_LEVEL=error
T=${MINDOODB_DIR:?}/src/__tests__/RustPeers${DIRECT:-}.test.ts
trap 'rm -f "$T"' EXIT
cp interop/peers.test.ts "$T"
cd "$MINDOODB_DIR"; NODE_OPTIONS=--experimental-vm-modules npx jest --forceExit --silent "RustPeers${DIRECT:-}.test"
