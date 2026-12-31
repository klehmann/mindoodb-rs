#!/bin/sh
# Runs the snippets for Blood against a server for trying: sdks/blood/test.sh
# Before: bindings/blood/build.sh test && cargo build -p mdb -p mdb-server
# Dora does not exist here.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cd "$here/../../bindings/blood"
export PORT=${PORT:-1979}
trap 'scripts/server.sh stop > /dev/null; rm -rf snippets; mv workspace.old workspace.blood' EXIT
cp workspace.blood workspace.old
rm -rf snippets; mkdir -p snippets/mindoodb-lib
sed 's/"direct_tests"/"snippets"/' tests/package.blood > snippets/package.blood; cp tests/mindoodb-lib/libmdb_c.a snippets/mindoodb-lib/
sed 's|"tests", |"tests", "snippets", |' workspace.old > workspace.blood
scripts/server.sh start
sed -e "s|https://db.example.com|http://127.0.0.1:$PORT|" -e "s|\"IDENTITY\"|\"$(ls "$PWD"/.server/data/system-admin-*.identity.json)\"|" \
  -e 's|, "Dora Lee/Acme"\]|]|' -e "s|\"PASSWORD\"|\"$PWD/.server/admin-password\"|" "$here/snippets_tests.blood" > snippets/snippets_tests.blood
blood check snippets
blood test -k "the snippets of the Learning Center" --show-output
sleep 60 # A server lets one address ask only ten times in a minute.
blood test -k "without any device" --show-output
sleep 60
blood test -k "the sheets of the Learning Center" --show-output
