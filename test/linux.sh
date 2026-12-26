#!/usr/bin/env bash
# All Rust tests on Linux (Alpine, musl, as in the image of the server), in Docker: what git knows of
# this directory is copied into a container. What was compiled stays in a volume until `--clean`.
#   test/linux.sh [--clean] [arguments of each.py]
set -euo pipefail
cd "$(dirname "$0")/.."
V=mindoodb-rs-linux-tests; IMAGE=${IMAGE:-rust:1.97-alpine}
if [ "${1:-}" = --clean ]; then docker volume rm "$V"; exit; fi
[ $# -gt 0 ] || set -- --whole --jobs 4 --limit 300
git ls-files -z --cached --others --exclude-standard | tar --null -T - -c 2>/dev/null |
  docker run --rm -i --cpus "${CPUS:-8}" -v "$V:/work" "$IMAGE" sh -euc '
    apk add -q musl-dev make python3
    rm -rf /work/src; mkdir -p /work/src /work/cargo /work/target; tar -x -C /work/src
    cd /work/src; rm -f rust-toolchain.toml; ln -s /work/target target
    adduser -D -H tester; chown tester /work /work/src /work/cargo /work/target; chown -R tester /work/src
    cat > /work/run.sh <<X
export PATH=$PATH CARGO_HOME=/work/cargo RUSTUP_HOME=$RUSTUP_HOME CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cd /work/src; uname -srm; rustc --version
cargo test -q -p mindoodb-core --doc > /dev/null
exec python3 each.py "\$@"
X
    su tester -s /bin/sh -c "sh /work/run.sh $*"' sh "$@"
