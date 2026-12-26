#!/usr/bin/env bash
# All ways into a tenant: every SDK as it was built last on this computer, against a TypeScript server and
# the Rust server, each test with a server of its own. Then devices of both kinds in one tenant.
#   MINDOODB_DIR=<checkout with node_modules and dist> joining-all.sh [LOGS]
# Before: build.sh of the bindings (`mac` or `test`) and `cargo build --release -p mdb-server`.
# Needs PLAYWRIGHT_DIR for the browsers; ANDROID_HOME and JAVA_HOME.
set -uo pipefail
cd "$(dirname "$0")/.."; W=$PWD; L=${1:-$(mktemp -d)}; mkdir -p "$L"; L=$(cd "$L" && pwd); failed=0
one() { # name, directory, kind of server, command
  local name=$1 dir=$2 kind=$3; shift 3
  (cd "$dir" && "$W/interop/joining.sh" "$kind" "$@") > "$L/$name-$kind.log" 2>&1 && echo "$name, $kind server: fine" || { echo "$name, $kind server: FAILED, see $L/$name-$kind.log"; return 1; }
}
MINDOODB_DIR=$(cd "${MINDOODB_DIR:?}" && pwd); export MINDOODB_DIR
(cd bindings/swift && swift build --build-tests -q) || exit 1
for kind in ts rust; do
  all=()
  one swift bindings/swift $kind swift test --skip-build --filter allWaysIntoATenant & all+=($!)
  one kotlin "$W" $kind bindings/android/build.sh test --rerun --tests '*allWaysIntoATenant' & all+=($!)
  one dart bindings/dart $kind dart test --name 'all ways' & all+=($!)
  one react-native bindings/react-native $kind node --import tsx --test --test-name-pattern 'all ways' test/tenant.test.ts & all+=($!)
  one mixed-sdk-founds bindings/react-native $kind node --import tsx ../../interop/mixed.mjs sdk & all+=($!)
  one mixed-ts-founds bindings/react-native $kind node --import tsx ../../interop/mixed.mjs ts & all+=($!)
  one chromium "$W" $kind node bindings/web/test/run.cjs chromium & all+=($!)
  one webkit "$W" $kind node bindings/web/test/run.cjs webkit & all+=($!)
  for p in "${all[@]}"; do wait "$p" || failed=1; done
done
exit $failed
