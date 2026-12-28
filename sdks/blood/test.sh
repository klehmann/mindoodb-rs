#!/bin/sh
# Runs the snippets for Blood against a server for trying: sdks/blood/test.sh CLONE
# CLONE is a clone of mindoodb-sdk-blood with tests/mindoodb-lib and, in .server/, the programs mdb and mdb-server.
# Dora does not exist here.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cd "$1"
export PORT=${PORT:-1979}
trap 'scripts/server.sh stop > /dev/null' EXIT
scripts/server.sh start
sed -e "s|https://db.example.com|http://127.0.0.1:$PORT|" -e "s|\"IDENTITY\"|\"$(ls "$PWD"/.server/data/system-admin-*.identity.json)\"|" \
  -e 's|, "Dora Lee/Acme"\]|]|' -e "s|\"PASSWORD\"|\"$PWD/.server/admin-password\"|" "$here/snippets_tests.blood" > tests/snippets_tests.blood
blood check tests
blood test -k "the snippets of the Learning Center" --show-output
sleep 60 # A server lets one address ask only ten times in a minute.
blood test -k "without any device" --show-output
