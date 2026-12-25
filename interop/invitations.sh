#!/usr/bin/env bash
# Runs the TypeScript scenario for invitations and join requests against the Rust server.
#   MINDOODB_DIR=<checkout with node_modules> invitations.sh [server binary]
set -euo pipefail
cd "$(dirname "$0")/.."
export MDB_SERVER_BIN=$PWD/${1:-target/release/mdb-server} MINDOO_LOG_LEVEL=error
T=${MINDOODB_DIR:?}/src/__tests__/RustInvitations.test.ts
trap 'rm -f "$T"' EXIT
cp interop/invitations.test.ts "$T"
cd "$MINDOODB_DIR"; NODE_OPTIONS=--experimental-vm-modules npx jest --silent RustInvitations
